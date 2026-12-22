//! Network discovery scans & imports, naming, controllers, traffic appliances, and network rules.

use super::*;

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        // Discovery Scans & Imports
        .route(
            "/network-device-discovery-scan/{scanId}/run",
            post(network_discovery_scan_run),
        )
        .route(
            "/network-device-discovery-import/start",
            post(discovery_import_start),
        )
        .route(
            "/network-device-discovery-import/start-from-discovered-devices",
            post(discovery_import_start_from_discovered),
        )
        .route(
            "/network-device-discovery-import/start-from-devices",
            post(discovery_import_start_from_devices),
        )
        .route(
            "/network-device-discovery-import/import/{importId}",
            get(discovery_import_get),
        )
        .route(
            "/network-device-discovery-import/scan/{scanId}/latest",
            get(discovery_import_scan_latest),
        )
        .route(
            "/network-device-discovery-import/active",
            get(discovery_import_active),
        )
        .route(
            "/network-device-discovery-import/import/{importId}/stop",
            post(discovery_import_stop),
        )
        .route(
            "/network-device-discovery-import/import/{importId}/retry",
            post(discovery_import_retry),
        )
        // Naming
        .route(
            "/network-device-naming/preview-scan",
            post(network_naming_preview_scan),
        )
        .route(
            "/network-device-naming/preview-discovered-devices",
            post(network_naming_preview_discovered),
        )
        .route("/network-device-naming/plan", post(network_naming_plan))
        .route("/network-device-naming/apply", post(network_naming_apply))
        // Discovered Devices
        .route(
            "/network-discovered-device/list",
            post(discovered_device_list),
        )
        .route(
            "/network-discovered-device/ids",
            post(discovered_device_ids),
        )
        .route(
            "/network-discovered-device/hide-from-map",
            post(discovered_device_hide),
        )
        .route(
            "/network-discovered-device/show-on-map",
            post(discovered_device_show),
        )
        .route(
            "/network-discovered-device/show-everything-on-map",
            post(discovered_device_show_all),
        )
        // Controller & Device Management Connections
        .route(
            "/network-controller-connection/test",
            post(controller_connection_test),
        )
        .route(
            "/network-controller-connection/{connectionId}/read-now",
            post(controller_connection_read_now),
        )
        .route(
            "/network-controller-connection/{connectionId}/add-devices",
            post(controller_connection_add_devices),
        )
        .route(
            "/device-management-connection/test",
            post(device_management_connection_test),
        )
        .route(
            "/device-management-connection/{connectionId}/read-now",
            post(device_management_connection_read_now),
        )
        // Traffic: the routes analytics does not serve.
        .route(
            "/network-traffic/usage-appliances",
            post(traffic_usage_appliances),
        )
        .route(
            "/network-traffic/link-appliance",
            post(traffic_link_appliance),
        )
        .route(
            "/network-traffic/unlink-appliance",
            post(traffic_unlink_appliance),
        )
        // Network Rules
        .route(
            "/network-site-assignment-rule/{ruleId}/run",
            post(run_site_assignment_rule),
        )
        .route(
            "/network-device-auto-import-rule/{ruleId}/run",
            post(run_auto_import_rule),
        )
        .route(
            "/network-device-label-rule/{ruleId}/run",
            post(run_label_rule),
        )
}

pub(super) async fn network_discovery_scan_run(
    State(state): State<Arc<CoreDomainState>>,
    Path(scan_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&scan_id, "Invalid scanId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    // Running a scan edits it, as the CRUD API asks.
    let update = DatabaseRequestType::Update;
    check_model_permissions(&NETWORK_DEVICE_DISCOVERY_SCAN, &props, update)?;

    if let (Some(pool), Ok(pid), Ok(scan_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&sid),
    ) {
        let existing: Option<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "NetworkDeviceDiscoveryScan"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(scan_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading discovery scan: {e}")))?;

        let Some(current_status) = existing else {
            return Err(DomainError::NotFound(
                "Discovery scan not found.".to_string(),
            ));
        };
        if current_status.eq_ignore_ascii_case("Running") {
            return Err(DomainError::BadData(
                "This discovery scan is already running.".to_string(),
            ));
        }

        let actor_user_id = props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s.trim()).ok());
        sqlx::query(
            r#"UPDATE "NetworkDeviceDiscoveryScan"
               SET "status" = 'Pending',
                   "statusMessage" = NULL,
                   "startedAt" = NULL,
                   "completedAt" = NULL,
                   "runRequestedAt" = NOW(),
                   "runRequestedByUserId" = $3,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(scan_uuid)
        .bind(pid)
        .bind(actor_user_id)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed queueing discovery scan: {e}")))?;
    }

    Ok(Json(json!({
        "projectId": project_id,
        "scanId": sid,
        "status": "Pending",
    })))
}

pub(super) async fn create_discovery_import(
    state: Arc<CoreDomainState>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    source: &str,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    if source == "devices" {
        assert_can_read_devices(&props)?;
        assert_can_create_monitors(&props)?;
    } else {
        if source == "scan" {
            assert_can_see_imports(&props)?;
        } else {
            assert_can_read_discovered_devices(&props)?;
        }
        assert_can_create_devices(&props)?;
        if asks_for_monitors(&payload) {
            assert_can_create_monitors(&props)?;
        }
    }

    if let Some(work) = NetworkWork::of(&state, &project_id, &props).await? {
        let source = match source {
            "scan" => ImportSource::Scan,
            "devices" => ImportSource::Devices,
            _ => ImportSource::DiscoveredDevices,
        };
        return work.start_import(source, &payload).await;
    }

    let scan_id_opt = payload
        .get("scanId")
        .or_else(|| payload.get("networkDeviceDiscoveryScanId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| parse_uuid(s, "Invalid scanId."))
        .transpose()?;

    if source == "scan" && scan_id_opt.is_none() {
        return Err(DomainError::BadData("scanId is required.".to_string()));
    }

    let created = NetworkDiscoveryImportRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        scan_id: scan_id_opt,
        is_of_devices: source == "devices",
        status: "Queued".to_string(),
        imported_count: 0,
        retry_count: 0,
        retry_of_import_id: None,
        resume_count: 0,
        created_at_ms: state.now_ms(),
    };
    state.store.upsert_discovery_import(created.clone()).await?;
    Ok(Json(json!({ "import": created })))
}

pub(super) async fn discovery_import_start(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    create_discovery_import(st, headers, qp, body, "scan").await
}

pub(super) async fn discovery_import_start_from_discovered(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    create_discovery_import(st, headers, qp, body, "discovered-devices").await
}

pub(super) async fn discovery_import_start_from_devices(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    create_discovery_import(st, headers, qp, body, "devices").await
}

pub(super) async fn discovery_import_get(
    State(state): State<Arc<CoreDomainState>>,
    Path(import_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let iid = parse_uuid(&import_id, "This import was not found.")?;
    let shows_all = qp.get("results").is_some_and(|results| results == "all");
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    if let Some(work) = NetworkWork::of(&state, &project_id, &props).await? {
        return work.show_import(id_of_path(&iid)?, shows_all).await;
    }
    let job = state
        .store
        .get_discovery_import(&iid)
        .await?
        .filter(|j| j.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Discovery import not found.".to_string()))?;
    assert_can_see_import(&props, &job)?;
    Ok(Json(json!({ "import": job })))
}

pub(super) async fn discovery_import_scan_latest(
    State(state): State<Arc<CoreDomainState>>,
    Path(scan_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&scan_id, "This discovery scan was not found.")?;
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_see_imports(&props)?;
    if let Some(work) = NetworkWork::of(&state, &project_id, &props).await? {
        return work.latest_import(id_of_path(&sid)?).await;
    }
    let imports = state.store.list_discovery_imports(&project_id).await?;
    let latest = imports
        .into_iter()
        .filter(|j| {
            j.scan_id
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(&sid))
        })
        .max_by_key(|j| (j.created_at_ms, j.id.clone()));
    Ok(Json(json!({ "scanId": sid, "import": latest })))
}

pub(super) async fn discovery_import_active(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    if let Some(work) = NetworkWork::of(&state, &project_id, &props).await? {
        return work.active_imports().await;
    }
    let can_see_scans = assert_can_see_imports(&props).is_ok();
    let can_see_list = assert_can_read_discovered_devices(&props).is_ok();
    let can_see_devices = assert_can_read_devices(&props).is_ok();
    if !can_see_scans && !can_see_list && !can_see_devices {
        assert_can_see_imports(&props)?;
    }
    let active: Vec<NetworkDiscoveryImportRecord> = state
        .store
        .list_discovery_imports(&project_id)
        .await?
        .into_iter()
        .filter(is_import_active)
        .filter(|j| {
            if j.scan_id.is_some() {
                can_see_scans
            } else if j.is_of_devices {
                can_see_devices
            } else {
                can_see_list
            }
        })
        .collect();
    Ok(Json(json!({ "imports": active })))
}

pub(super) async fn discovery_import_stop(
    State(state): State<Arc<CoreDomainState>>,
    Path(import_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let iid = parse_uuid(&import_id, "This import was not found.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    if let Some(work) = NetworkWork::of(&state, &project_id, &props).await? {
        return work.stop_import(id_of_path(&iid)?).await;
    }
    assert_can_create_devices(&props)?;
    let mut job = state
        .store
        .get_discovery_import(&iid)
        .await?
        .filter(|j| j.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Discovery import not found.".to_string()))?;
    job.status = "Stopped".to_string();
    state.store.upsert_discovery_import(job.clone()).await?;
    Ok(Json(json!({ "import": job })))
}

/// Whether an import has not finished: queued or running, as Node's
/// `isDiscoveryImportActive` (`Types/NetworkDevice/DiscoveryImport.ts`) has it.
pub(super) fn is_import_active(job: &NetworkDiscoveryImportRecord) -> bool {
    matches!(job.status.as_str(), "Queued" | "Running")
}

pub(super) async fn discovery_import_retry(
    State(state): State<Arc<CoreDomainState>>,
    Path(import_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let iid = parse_uuid(&import_id, "This import was not found.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    if let Some(work) = NetworkWork::of(&state, &project_id, &props).await? {
        return work.retry_import(id_of_path(&iid)?).await;
    }
    let earlier = state
        .store
        .get_discovery_import(&iid)
        .await?
        .filter(|j| j.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Discovery import not found.".to_string()))?;
    if is_import_active(&earlier) {
        return Err(DomainError::BadData(
            "This import is still running. Its failed hosts can be tried again once it finishes."
                .to_string(),
        ));
    }
    if earlier.is_of_devices {
        assert_can_read_devices(&props)?;
    } else {
        assert_can_create_devices(&props)?;
    }
    let retried = NetworkDiscoveryImportRecord {
        id: uuid::Uuid::new_v4().to_string(),
        project_id,
        scan_id: earlier.scan_id,
        is_of_devices: earlier.is_of_devices,
        status: "Queued".to_string(),
        imported_count: 0,
        retry_count: earlier.retry_count.saturating_add(1),
        retry_of_import_id: Some(earlier.id),
        resume_count: 0,
        created_at_ms: state.now_ms(),
    };
    state.store.upsert_discovery_import(retried.clone()).await?;
    Ok(Json(json!({ "import": retried })))
}

pub(super) async fn network_naming_op(
    state: Arc<CoreDomainState>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    action: &str,
    require_write: bool,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, require_write).await?;
    match action {
        "preview-scan" => assert_can_see_imports(&props)?,
        "preview-discovered-devices" => assert_can_read_discovered_devices(&props)?,
        _ => assert_can_apply_naming_rules(&props)?,
    }
    let work = NetworkWork::of(&state, &project_id, &props).await?;
    // A store with no Postgres holds no naming rule: nothing is named or renamed.
    match (action, work) {
        ("preview-scan", Some(work)) => work.preview_scan_names(&payload).await,
        ("preview-discovered-devices", Some(work)) => work.preview_endpoint_names(&payload).await,
        ("preview-scan" | "preview-discovered-devices", None) => {
            Ok(Json(json!({ "hasRules": false, "items": [] })))
        }
        ("plan", Some(work)) => work.plan_names(&payload).await,
        ("plan", None) => Ok(Json(json!({
            "hasRules": false,
            "devicesChecked": 0,
            "items": [],
            "followingCount": 0,
            "isTruncated": false,
        }))),
        (_, Some(work)) => work.apply_names(&payload).await,
        (_, None) => Ok(Json(json!({ "renamed": 0, "skipped": [] }))),
    }
}

pub(super) async fn network_naming_preview_scan(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "preview-scan", false).await
}

pub(super) async fn network_naming_preview_discovered(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "preview-discovered-devices", false).await
}

pub(super) async fn network_naming_plan(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "plan", false).await
}

pub(super) async fn network_naming_apply(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    network_naming_op(st, headers, qp, body, "apply", true).await
}

pub(super) async fn discovered_device_list(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_discovered_devices(&props)?;
    let devices = state.store.list_discovered_devices(&project_id).await?;
    Ok(Json(json!({ "devices": devices })))
}

pub(super) async fn discovered_device_ids(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_discovered_devices(&props)?;
    let ids: Vec<String> = state
        .store
        .list_discovered_devices(&project_id)
        .await?
        .into_iter()
        .map(|d| d.id)
        .collect();
    Ok(Json(json!({ "ids": ids })))
}

pub(super) async fn discovered_device_set_hidden(
    state: Arc<CoreDomainState>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
    hidden: bool,
    all: bool,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_read_discovered_devices(&props)?;
    assert_can_change_map(&props, hidden)?;
    let target_ids: HashSet<String> = payload
        .get("ids")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let devices = state.store.list_discovered_devices(&project_id).await?;
    let mut updated = 0usize;
    for mut d in devices {
        if all || target_ids.contains(&d.id.to_ascii_lowercase()) {
            d.hidden_from_map = hidden;
            state.store.upsert_discovered_device(d).await?;
            updated += 1;
        }
    }
    Ok(Json(
        json!({ "updatedCount": updated, "hiddenFromMap": hidden }),
    ))
}

pub(super) async fn discovered_device_hide(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    discovered_device_set_hidden(st, headers, qp, body, true, false).await
}

pub(super) async fn discovered_device_show(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    discovered_device_set_hidden(st, headers, qp, body, false, false).await
}

pub(super) async fn discovered_device_show_all(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    discovered_device_set_hidden(st, headers, qp, body, false, true).await
}

pub(super) async fn controller_connection_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    let ctx = ConnectionTestContext {
        project_id: Some(project_id),
        encryption_secret: Some(state.config.encryption_secret.clone()),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
    };
    let res = state
        .controller_prober
        .test_connection(&ctx, &Value::Object(payload))
        .await?;
    Ok(Json(res))
}

pub(super) const OPERATE_DEVICE_MANAGEMENT_REFUSED_MESSAGE: &str =
    "Project Owners and Project Admins can connect, test and read device management connections.";

pub(super) fn assert_can_operate_device_management(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    assert_permitted_in_project(
        props,
        project_id,
        &["ProjectOwner", "ProjectAdmin"],
        OPERATE_DEVICE_MANAGEMENT_REFUSED_MESSAGE,
    )
}

pub(super) async fn device_management_connection_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_device_management(&props, &project_id)?;
    let block_private_addresses =
        state.config.billing_enabled || state.config.data_source_block_private_addresses;
    let transport: Arc<dyn crate::device_management::transport::Transport> = state
        .device_management_transport
        .clone()
        .unwrap_or_else(|| {
            Arc::new(crate::device_management::transport::Guarded::new(
                block_private_addresses,
            ))
        });
    let res = test_device_management_connection(
        state.store.pg_pool(),
        &project_id,
        &Value::Object(payload),
        Some(&state.config.encryption_secret),
        state.config.previous_encryption_secret.as_deref(),
        transport,
    )
    .await?;
    Ok(Json(res))
}

pub(super) async fn device_management_connection_read_now(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_device_management(&props, &project_id)?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::NotFound(
            "Device management connection not found.".to_string(),
        ));
    };
    let res = enqueue_device_management_read_now(pool, &project_id, &cid).await?;
    Ok(Json(res))
}

pub(super) async fn controller_connection_read_now(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    let res = state.controller_prober.read_now(&project_id, &cid).await?;
    Ok(Json(res))
}

/// Only who may change a project's controller connections - its owners and
/// admins - connects, tests and reads them (Node's
/// `NetworkControllerConnectionAPI.assertCanOperate`).
pub(super) fn assert_can_operate_controllers(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    assert_permitted_in_project(
        props,
        project_id,
        &["ProjectOwner", "ProjectAdmin"],
        OPERATE_CONTROLLERS_REFUSED_MESSAGE,
    )
}

/// Asks for the connection's Meraki devices that are no network device here to be added
/// (Node's `NetworkControllerConnectionAPI` `add-devices`): `{ productTypes, groupBySite?,
/// probeId? }`, checked, recorded on the connection and its job queued
/// (`NetworkControllerDeviceAddRunner.ask`). Answers the connection's `lastDeviceAdd`; the job
/// adds the devices as the person who asked.
pub(super) async fn controller_connection_add_devices(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_controllers(&props, &project_id)?;
    let request = DeviceAddRequest::read(&Value::Object(payload))
        .map_err(|message| DomainError::BadData(message.to_string()))?;
    assert_may_add(&props, &request).map_err(ask_refusal)?;
    let pool = state.store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "Adding a Meraki organization's devices needs the database.".to_string(),
        )
    })?;
    let (pid, conn_uuid) = (
        Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid tenantId".to_string()))?,
        Uuid::parse_str(&cid)
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?,
    );
    // `assertResourceBelongsToProject`: a connection of another project, or none, is refused.
    let belongs: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "NetworkControllerConnection"
             WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#,
    )
    .bind(conn_uuid)
    .bind(pid)
    .fetch_one(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Failed reading controller connection: {e}")))?;
    if !belongs {
        return Err(DomainError::NotAuthorized(
            "You are not authorized to access this project's data.".to_string(),
        ));
    }
    if let Some(probe) = request.probe_id.as_deref() {
        let attachable = is_probe_attachable(pool, probe, pid)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed reading the probe: {e}")))?;
        if !attachable {
            return Err(DomainError::BadData(
                DEVICE_ADD_PROBE_NOT_ATTACHABLE.to_string(),
            ));
        }
    }
    let user_id = props
        .user_id
        .clone()
        .ok_or_else(|| DomainError::NotAuthenticated("Sign in to add devices.".to_string()))?;
    let asked = ask(pool, pid, conn_uuid, &user_id, request, Utc::now())
        .await
        .map_err(|e| DomainError::Internal(format!("Failed recording the ask: {e}")))?
        .map_err(ask_refusal)?;
    Ok(Json(json!({ "lastDeviceAdd": asked.to_json() })))
}

/// An ask's refusal, as the API answers it.
pub(super) fn ask_refusal(refusal: AskRefusal) -> DomainError {
    match refusal {
        AskRefusal::BadData(message) => DomainError::BadData(message),
        AskRefusal::NotAuthorized(message) => DomainError::NotAuthorized(message),
    }
}

pub(super) async fn traffic_usage_appliances(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("NetworkDevice", &props)?;
    assert_can_read("NetworkControllerConnection", &props)?;
    let target_device_id = payload
        .get("networkDeviceId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|s| parse_uuid(s, "Invalid networkDeviceId."))
        .transpose()?;
    let search = payload.get("search").and_then(Value::as_str);

    let mut devices = state.store.list_network_devices(&project_id).await?;
    // Backfill serial_number from linked_appliances map for in-memory fixtures.
    let linked_raw = state.store.list_linked_appliances(&project_id).await?;
    for entry in &linked_raw {
        if let (Some(app_id), Some(dev_id)) = (
            entry.get("applianceId").and_then(Value::as_str),
            entry.get("networkDeviceId").and_then(Value::as_str),
        ) {
            if let Some(dev) = devices
                .iter_mut()
                .find(|d| d.id.eq_ignore_ascii_case(dev_id))
            {
                if dev.serial_number.is_none() {
                    dev.serial_number = Some(app_id.to_ascii_uppercase());
                }
            }
        }
    }

    let target_device = target_device_id
        .as_deref()
        .and_then(|tid| devices.iter().find(|d| d.id.eq_ignore_ascii_case(tid)));

    let rows = if let Some(ch) = state.clickhouse.as_ref() {
        let conn_names = state
            .store
            .list_controller_connection_names(&project_id)
            .await?;
        let mut ch_rows =
            query_usage_appliances_from_clickhouse(ch, &project_id, state.now_ms()).await?;
        for row in &mut ch_rows {
            if let Some(cid) = &row.connection_id {
                if let Some(cname) = conn_names.get(&cid.to_ascii_lowercase()) {
                    row.connection_name = cname.clone();
                }
            }
        }
        ch_rows
    } else {
        linked_raw
            .into_iter()
            .filter_map(|entry| {
                let serial = entry
                    .get("applianceId")
                    .and_then(Value::as_str)?
                    .trim()
                    .to_ascii_uppercase();
                if serial.is_empty() {
                    return None;
                }
                Some(TrafficUsageApplianceRow {
                    serial,
                    name: String::new(),
                    controller_network_id: String::new(),
                    controller_network_name: String::new(),
                    connection_id: None,
                    connection_name: String::new(),
                    last_seen_at: String::new(),
                    octets: 0,
                })
            })
            .collect()
    };

    Ok(Json(rank_and_filter_usage_appliances(
        rows,
        &devices,
        target_device,
        search,
    )))
}

pub(super) async fn traffic_link_appliance(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let device_id = parse_uuid(
        payload
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("networkDeviceId is required.".to_string()))?,
        "Invalid networkDeviceId.",
    )?;
    let raw_serial = payload
        .get("deviceSerial")
        .or_else(|| payload.get("applianceId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let serial = validate_appliance_serial(raw_serial)?;

    check_model_permissions(&NETWORK_DEVICE, &props, DatabaseRequestType::Update)?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &device_id,
        &project_id,
        &props,
        "Network device not found",
    )
    .await?;
    let mut device = state
        .store
        .get_network_device(&project_id, &device_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found".to_string()))?;

    // Check if target device already holds a different serial number.
    if let Some(existing) = device.serial_number.as_deref() {
        if !existing.trim().is_empty() && !existing.trim().eq_ignore_ascii_case(&serial) {
            return Err(DomainError::BadData(
                "This network device is already linked to another appliance serial number. Unlink it first."
                    .to_string(),
            ));
        }
    }

    // Check if another device in the project already holds this serial number.
    let all_devices = state.store.list_network_devices(&project_id).await?;
    let linked_raw = state.store.list_linked_appliances(&project_id).await?;
    let conflicting_device = all_devices.iter().find(|d| {
        !d.id.eq_ignore_ascii_case(&device_id)
            && (d
                .serial_number
                .as_deref()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(&serial))
                || linked_raw.iter().any(|e| {
                    e.get("applianceId")
                        .and_then(Value::as_str)
                        .is_some_and(|a| a.eq_ignore_ascii_case(&serial))
                        && e.get("networkDeviceId")
                            .and_then(Value::as_str)
                            .is_some_and(|did| did.eq_ignore_ascii_case(&d.id))
                }))
    });
    if let Some(conflict) = conflicting_device {
        let can_read_devices =
            check_table_level_permissions(&NETWORK_DEVICE, &props, DatabaseRequestType::Read)
                .is_ok();
        let msg = if can_read_devices && !conflict.name.is_empty() {
            format!(
                "Appliance {serial} is already linked to network device \"{}\". Unlink it there first.",
                conflict.name
            )
        } else {
            format!(
                "Appliance {serial} is already linked to another network device in this project."
            )
        };
        return Err(DomainError::BadData(msg));
    }

    // When ClickHouse is attached, verify the appliance reported traffic in the last 7 days.
    if let Some(ch) = state.clickhouse.as_ref() {
        if !has_appliance_reported_in_7d(ch, &project_id, &serial, state.now_ms()).await? {
            return Err(DomainError::BadData(format!(
                "Appliance {serial} has not reported traffic in the last 7 days."
            )));
        }
    }

    device.serial_number = Some(serial.clone());
    state.store.upsert_network_device(device).await?;
    state
        .store
        .set_linked_appliance(&project_id, &serial, Some(device_id.clone()))
        .await?;

    let is_refiled = if let Some(ch) = state.clickhouse.as_ref() {
        refile_appliance_traffic_in_clickhouse(ch, &project_id, &serial, &device_id, state.now_ms())
            .await
    } else {
        true
    };

    Ok(Json(json!({
        "deviceSerial": serial,
        "isRefiled": is_refiled,
    })))
}

pub(super) async fn traffic_unlink_appliance(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let device_id = parse_uuid(
        payload
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("networkDeviceId is required.".to_string()))?,
        "Invalid networkDeviceId.",
    )?;
    check_model_permissions(&NETWORK_DEVICE, &props, DatabaseRequestType::Update)?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &device_id,
        &project_id,
        &props,
        "Network device not found",
    )
    .await?;
    let mut device = state
        .store
        .get_network_device(&project_id, &device_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found".to_string()))?;

    let serial = device
        .serial_number
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            payload
                .get("deviceSerial")
                .or_else(|| payload.get("applianceId"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
        })
        .ok_or_else(|| {
            DomainError::BadData("This network device is not linked to an appliance.".to_string())
        })?;
    let serial = validate_appliance_serial(&serial)?;

    device.serial_number = None;
    state.store.upsert_network_device(device).await?;
    state
        .store
        .set_linked_appliance(&project_id, &serial, None)
        .await?;

    let is_refiled = if let Some(ch) = state.clickhouse.as_ref() {
        refile_appliance_traffic_in_clickhouse(
            ch,
            &project_id,
            &serial,
            &project_id,
            state.now_ms(),
        )
        .await
    } else {
        true
    };

    Ok(Json(json!({
        "deviceSerial": serial,
        "isRefiled": is_refiled,
    })))
}

/// A body flag read as Node's `readBooleanFlag` (`NetworkRuleRun.ts`) reads
/// one: absent or `null` is `false`, a boolean is itself, and anything else
/// is refused - a `"true"` string must never run for real what its caller
/// asked to simulate.
pub(super) fn read_boolean_flag(
    payload: &Map<String, Value>,
    key: &str,
) -> Result<bool, DomainError> {
    match payload.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err(DomainError::BadData(format!(
            "{key} must be a boolean (true or false)."
        ))),
    }
}

/// What a network rule's Run now answers an id in its path that is no UUID (Node's
/// `NetworkRuleRun.readRuleId`).
pub(super) const RULE_ID_REFUSED: &str = "Invalid Rule ID.";

pub(super) async fn run_site_assignment_rule(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, RULE_ID_REFUSED)?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_run_rule(
        &props,
        "NetworkSiteAssignmentRule",
        "site assignment rules",
        false,
    )?;
    let overwrite_existing = read_boolean_flag(&payload, "overwriteExisting")?;

    if let (Some(pool), Ok(pid), Ok(rule_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&rid),
    ) {
        let rule_row = sqlx::query(
            r#"SELECT "_id", "siteId", "subnetCidr", "hostnamePattern", "priority"
               FROM "NetworkSiteAssignmentRule"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site assignment rule: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Site assignment rule not found.".to_string()))?;

        let target_site_id: Uuid = rule_row
            .try_get("siteId")
            .map_err(|e| DomainError::Internal(format!("Invalid rule siteId: {e}")))?;
        let subnet_cidr: Option<String> = rule_row.try_get("subnetCidr").ok().flatten();
        let hostname_pat: Option<String> = rule_row.try_get("hostnamePattern").ok().flatten();
        let priority: i32 = rule_row.try_get("priority").unwrap_or(0);

        let higher_rules = sqlx::query(
            r#"SELECT "subnetCidr", "hostnamePattern"
               FROM "NetworkSiteAssignmentRule"
               WHERE "projectId" = $1
                 AND "_id" <> $2
                 AND "deletedAt" IS NULL
                 AND "priority" < $3"#,
        )
        .bind(pid)
        .bind(rule_uuid)
        .bind(priority)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading higher priority rules: {e}")))?;

        let device_rows = sqlx::query(
            r#"SELECT "_id", "name", "hostname", "siteId"
               FROM "NetworkDevice"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
               ORDER BY "_id" ASC
               LIMIT 10000"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading devices for rule run: {e}")))?;

        let matches_site_rule =
            |cidr: Option<&str>, hpat: Option<&str>, name: &str, host: &str| -> bool {
                let cidr_ok = match cidr.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(c) => ip_matches_cidr(host, c),
                    None => true,
                };
                let host_ok = match hpat.map(str::trim).filter(|s| !s.is_empty()) {
                    Some(p) => matches_network_pattern(name, p) || matches_network_pattern(host, p),
                    None => true,
                };
                cidr_ok && host_ok
            };

        let mut devices_evaluated = 0usize;
        let mut devices_matched = 0usize;
        let mut devices_assigned = 0usize;
        let mut already_in_rule_site = 0usize;
        let mut skipped_another_site = 0usize;
        let mut claimed_higher = 0usize;
        let mut devices_failed = 0usize;
        let mut touched_sites: HashSet<Uuid> = HashSet::new();

        for dr in device_rows {
            devices_evaluated += 1;
            let Ok(did) = dr.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: String = dr.try_get("name").unwrap_or_default();
            let host: String = dr.try_get("hostname").unwrap_or_default();
            let current_site: Option<Uuid> = dr.try_get("siteId").ok().flatten();

            if !matches_site_rule(
                subnet_cidr.as_deref(),
                hostname_pat.as_deref(),
                &name,
                &host,
            ) {
                continue;
            }
            devices_matched += 1;

            let higher_claims = higher_rules.iter().any(|hr| {
                let hc: Option<String> = hr.try_get("subnetCidr").ok().flatten();
                let hp: Option<String> = hr.try_get("hostnamePattern").ok().flatten();
                matches_site_rule(hc.as_deref(), hp.as_deref(), &name, &host)
            });
            if higher_claims {
                claimed_higher += 1;
                continue;
            }

            if current_site == Some(target_site_id) {
                already_in_rule_site += 1;
                continue;
            }
            if current_site.is_some() && !overwrite_existing {
                skipped_another_site += 1;
                continue;
            }

            match sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "siteId" = $2, "updatedAt" = NOW()
                   WHERE "_id" = $1 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
            )
            .bind(did)
            .bind(target_site_id)
            .bind(pid)
            .execute(pool)
            .await
            {
                Ok(_) => {
                    devices_assigned += 1;
                    touched_sites.insert(target_site_id);
                    if let Some(prev) = current_site {
                        touched_sites.insert(prev);
                    }
                }
                Err(_) => {
                    devices_failed += 1;
                }
            }
        }

        // The devices' alert policies converge at the next five-minute sweep, as Node's bulk
        // device writes leave them to (`MAX_INLINE_RECONCILE_DEVICES`).
        if devices_assigned > 0 {
            let touched: Vec<Uuid> = touched_sites.into_iter().collect();
            request_network_site_rollups(pool, pid, &touched).await;
        }

        return Ok(Json(json!({
            "devicesEvaluated": devices_evaluated,
            "devicesMatched": devices_matched,
            "devicesAssigned": devices_assigned,
            "devicesAlreadyInRuleSite": already_in_rule_site,
            "devicesSkippedAlreadyInAnotherSite": skipped_another_site,
            "devicesClaimedByHigherPriorityRule": claimed_higher,
            "devicesFailed": devices_failed,
            "isTruncated": false,
        })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "devicesEvaluated": devices.len(),
        "devicesMatched": 0,
        "devicesAssigned": 0,
        "devicesAlreadyInRuleSite": 0,
        "devicesSkippedAlreadyInAnotherSite": 0,
        "devicesClaimedByHigherPriorityRule": 0,
        "devicesFailed": 0,
        "isTruncated": false,
    })))
}

pub(super) async fn run_label_rule(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, RULE_ID_REFUSED)?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_run_rule(
        &props,
        "NetworkDeviceLabelRule",
        "network device label rules",
        false,
    )?;

    if let (Some(pool), Ok(pid), Ok(rule_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&rid),
    ) {
        let rule_row = sqlx::query(
            r#"SELECT "_id", "networkDeviceNamePattern", "networkDeviceDescriptionPattern"
               FROM "NetworkDeviceLabelRule"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading label rule: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Network device label rule not found.".to_string()))?;

        let name_pat: Option<String> = rule_row.try_get("networkDeviceNamePattern").ok().flatten();
        let desc_pat: Option<String> = rule_row
            .try_get("networkDeviceDescriptionPattern")
            .ok()
            .flatten();

        let labels_to_add: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "labelId" FROM "NetworkDeviceLabelRuleLabelToAdd"
               WHERE "networkDeviceLabelRuleId" = $1"#,
        )
        .bind(rule_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading labels to add: {e}")))?;

        let device_rows = sqlx::query(
            r#"SELECT "_id", "name", COALESCE("description", '') AS "description"
               FROM "NetworkDevice"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
               ORDER BY "_id" ASC
               LIMIT 10000"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::Internal(format!("Failed reading devices for label rule: {e}"))
        })?;

        let mut devices_evaluated = 0usize;
        let mut devices_matched = 0usize;
        let mut devices_labeled = 0usize;
        let mut labels_attached = 0usize;
        let mut labels_failed = 0usize;

        for dr in device_rows {
            devices_evaluated += 1;
            let Ok(did) = dr.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: String = dr.try_get("name").unwrap_or_default();
            let desc: String = dr.try_get("description").unwrap_or_default();

            let name_ok = name_pat
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|p| matches_network_pattern(&name, p));
            let desc_ok = desc_pat
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|p| matches_network_pattern(&desc, p));
            if !name_ok || !desc_ok {
                continue;
            }
            devices_matched += 1;

            let mut attached_on_dev = 0usize;
            for &lid in &labels_to_add {
                match sqlx::query(
                    r#"INSERT INTO "NetworkDeviceLabel" ("networkDeviceId", "labelId")
                       VALUES ($1, $2)
                       ON CONFLICT DO NOTHING"#,
                )
                .bind(did)
                .bind(lid)
                .execute(pool)
                .await
                {
                    Ok(res) => {
                        if res.rows_affected() > 0 {
                            attached_on_dev += 1;
                            labels_attached += 1;
                        }
                    }
                    Err(_) => {
                        labels_failed += 1;
                    }
                }
            }
            if attached_on_dev > 0 {
                devices_labeled += 1;
            }
        }

        // The devices' alert policies converge at the next five-minute sweep, as Node's bulk
        // label writes leave them to (`MAX_INLINE_RECONCILE_DEVICES`).

        return Ok(Json(json!({
            "devicesEvaluated": devices_evaluated,
            "devicesMatched": devices_matched,
            "devicesLabeled": devices_labeled,
            "labelsAttached": labels_attached,
            "labelsFailed": labels_failed,
            "isTruncated": false,
        })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "devicesEvaluated": devices.len(),
        "devicesMatched": 0,
        "devicesLabeled": 0,
        "labelsAttached": 0,
        "labelsFailed": 0,
        "isTruncated": false,
    })))
}

pub(super) async fn run_auto_import_rule(
    State(state): State<Arc<CoreDomainState>>,
    Path(rule_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rule_id, RULE_ID_REFUSED)?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_can_run_rule(
        &props,
        "NetworkDeviceAutoImportRule",
        "auto-import rules",
        true,
    )?;
    let dry_run = read_boolean_flag(&payload, "dryRun")?;

    if let Some(work) = NetworkWork::of(&state, &project_id, &props).await? {
        return work.run_auto_import_rule(id_of_path(&rid)?, dry_run).await;
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    Ok(Json(json!({
        "hostsEvaluated": devices.len(),
        "hostsMatched": 0,
        "hostsExcluded": 0,
        "hostsSkippedAlreadyRegistered": 0,
        "devicesCreated": 0,
        "devicesFailed": 0,
        "monitorsWouldCreate": 0,
        "monitorsCreated": 0,
        "monitorsSkippedAlreadyExisting": 0,
        "monitorsSkippedUnsupportedHost": 0,
        "monitorsFailed": 0,
        "deviceFailureReasons": [],
        "monitorFailureReasons": [],
        "monitorProvisioningHalted": false,
        "isTruncated": false,
        "hostsPendingImport": 0,
        "monitorsPendingCreation": 0,
        "hasUnevaluatedScans": false,
        "hasMoreScans": false,
        "isDryRun": dry_run,
        "matchedIpAddressSample": [],
    })))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore, NetworkDeviceRecord};
    use crate::NetworkInventoryStore;
    use axum::http::HeaderValue;
    use ou_base_api::{
        AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
    };
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn owner_state_and_headers(
        project_id: &str,
        user_id: &str,
        store: Arc<dyn CoreStore>,
    ) -> Result<(Arc<CoreDomainState>, HeaderMap), Box<dyn std::error::Error>> {
        let resolver = Arc::new(InMemoryAuthResolver::new("disc-test-key"));
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_global_permissions(
            user_id,
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            user_id,
            project_id,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            vec![Uuid::new_v4().to_string()],
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: Some("sess-d".to_string()),
            is_master_admin: false,
            exp: None,
        })?;
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}"))?,
        );
        headers.insert(HEADER_PROJECT_ID, HeaderValue::from_str(project_id)?);
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            resolver as Arc<dyn AuthResolver>,
            store,
        ));
        Ok((state, headers))
    }

    #[tokio::test]
    async fn coverage_push_traffic_link_unlink_add_devices_and_rules() -> TestResult {
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let dev1 = Uuid::new_v4();
        let dev2 = Uuid::new_v4();
        let conn_id = Uuid::new_v4();

        // 1. In-memory traffic link/unlink/usage + read_boolean_flag + ask_refusal
        assert!(read_boolean_flag(
            &json!({"flag": "true"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
            "flag"
        )
        .is_err());
        assert!(matches!(
            ask_refusal(AskRefusal::BadData("x".to_string())),
            DomainError::BadData(_)
        ));
        assert!(matches!(
            ask_refusal(AskRefusal::NotAuthorized("y".to_string())),
            DomainError::NotAuthorized(_)
        ));

        let mem = Arc::new(InMemoryCoreStore::new());
        mem.upsert_network_device(NetworkDeviceRecord {
            id: dev1.to_string(),
            project_id: pid.to_string(),
            name: "MX-1".to_string(),
            ip_address: "10.0.0.1".to_string(),
            status: "Up".to_string(),
            ..NetworkDeviceRecord::default()
        })
        .await?;
        mem.upsert_network_device(NetworkDeviceRecord {
            id: dev2.to_string(),
            project_id: pid.to_string(),
            name: "MX-2".to_string(),
            ip_address: "10.0.0.2".to_string(),
            status: "Up".to_string(),
            serial_number: Some("Q2HP-2222-2222".to_string()),
            ..NetworkDeviceRecord::default()
        })
        .await?;
        mem.set_linked_appliance(&pid.to_string(), "Q2HP-2222-2222", Some(dev2.to_string()))
            .await?;
        let (mem_state, headers) = owner_state_and_headers(
            &pid.to_string(),
            &uid.to_string(),
            mem as Arc<dyn CoreStore>,
        )?;

        // traffic_usage_appliances
        let Json(usage) = traffic_usage_appliances(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"networkDeviceId": dev1.to_string()}).to_string()),
        )
        .await?;
        assert!(usage.is_object());

        // traffic_link_appliance: conflict with dev2 -> BadData; valid link on dev1 -> OK; relink different serial -> BadData
        assert!(traffic_link_appliance(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({"networkDeviceId": dev1.to_string(), "deviceSerial": "Q2HP-2222-2222"})
                    .to_string()
            ),
        )
        .await
        .is_err());
        let Json(linked) = traffic_link_appliance(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({"networkDeviceId": dev1.to_string(), "deviceSerial": "Q2HP-1111-1111"})
                    .to_string(),
            ),
        )
        .await?;
        assert_eq!(linked["deviceSerial"], "Q2HP-1111-1111");
        assert!(traffic_link_appliance(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({"networkDeviceId": dev1.to_string(), "deviceSerial": "Q2HP-9999-9999"})
                    .to_string()
            ),
        )
        .await
        .is_err());

        // traffic_unlink_appliance: valid -> OK, second unlink -> BadData
        let Json(unlinked) = traffic_unlink_appliance(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"networkDeviceId": dev1.to_string()}).to_string()),
        )
        .await?;
        assert_eq!(unlinked["deviceSerial"], "Q2HP-1111-1111");
        assert!(traffic_unlink_appliance(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"networkDeviceId": dev1.to_string()}).to_string()),
        )
        .await
        .is_err());

        // In-memory rules fallback + controller_connection_add_devices without PG -> ServiceUnavailable
        let _ = run_site_assignment_rule(
            State(Arc::clone(&mem_state)),
            Path(Uuid::new_v4().to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let _ = run_label_rule(
            State(Arc::clone(&mem_state)),
            Path(Uuid::new_v4().to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let _ = run_auto_import_rule(
            State(Arc::clone(&mem_state)),
            Path(Uuid::new_v4().to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        assert!(controller_connection_add_devices(
            State(Arc::clone(&mem_state)),
            Path(conn_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"productTypes": ["switch"]}).to_string()),
        )
        .await
        .is_err());

        // 2. Real PG: controller_connection_add_devices, run_site_assignment_rule, run_label_rule
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let sfx = pid.simple().to_string();
        let site1 = Uuid::new_v4();
        let site2 = Uuid::new_v4();
        let high_rule = Uuid::new_v4();
        let target_rule = Uuid::new_v4();
        let label_id = Uuid::new_v4();
        let label_rule = Uuid::new_v4();
        let probe_id = Uuid::new_v4();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'RuleCo', $2, 1)"#)
            .bind(pid).bind(format!("rc-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'u@acme.test', 'U', $2, 1)"#)
            .bind(uid).bind(format!("u-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'P', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("p-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkControllerConnection" ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version") VALUES ($1, $2, 'M', 'Meraki', TRUE, '{}', 1)"#)
            .bind(conn_id).bind(pid).execute(&pool).await?;
        for (sid, nm) in [(site1, "BranchA"), (site2, "BranchB")] {
            sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#)
                .bind(sid).bind(pid).bind(nm).bind(format!("{nm}-{}", sid.simple())).execute(&pool).await?;
        }
        sqlx::query(r#"INSERT INTO "NetworkSiteAssignmentRule" ("_id", "projectId", "siteId", "subnetCidr", "priority", "version") VALUES ($1, $2, $3, '10.1.0.1/32', 1, 1)"#)
            .bind(high_rule).bind(pid).bind(site2).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkSiteAssignmentRule" ("_id", "projectId", "siteId", "subnetCidr", "hostnamePattern", "priority", "version") VALUES ($1, $2, $3, '10.1.0.0/24', 'sw-*', 5, 1)"#)
            .bind(target_rule).bind(pid).bind(site1).execute(&pool).await?;

        for (nm, ip, sid) in [
            ("sw-claimed", "10.1.0.1", None),
            ("sw-already", "10.1.0.2", Some(site1)),
            ("sw-other", "10.1.0.3", Some(site2)),
            ("sw-assign", "10.1.0.4", None),
            ("rtr-nomatch", "192.168.1.1", None),
        ] {
            let id = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "siteId", "name", "slug", "hostname", "description", "isArchived", "version") VALUES ($1, $2, $3, $4, $5, $6, 'edge switch', FALSE, 1)"#)
                .bind(id).bind(pid).bind(sid).bind(nm).bind(format!("{nm}-{}", id.simple())).bind(ip)
                .execute(&pool).await?;
        }

        sqlx::query(r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version") VALUES ($1, $2, 'Edge', $3, '#0000ff', 1)"#)
            .bind(label_id).bind(pid).bind(format!("edge-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkDeviceLabelRule" ("_id", "projectId", "name", "networkDeviceNamePattern", "networkDeviceDescriptionPattern", "version") VALUES ($1, $2, 'Tag Edge', 'sw-*', '*edge*', 1)"#)
            .bind(label_rule).bind(pid).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkDeviceLabelRuleLabelToAdd" ("networkDeviceLabelRuleId", "labelId") VALUES ($1, $2)"#)
            .bind(label_rule).bind(label_id).execute(&pool).await?;

        let pg_store = Arc::new(PgCoreStore::new(pool));
        let (pg_state, _) = owner_state_and_headers(
            &pid.to_string(),
            &uid.to_string(),
            pg_store as Arc<dyn CoreStore>,
        )?;

        // controller_connection_add_devices: unknown conn -> NotAuthorized, bad probe -> BadData, valid -> OK
        assert!(controller_connection_add_devices(
            State(Arc::clone(&pg_state)),
            Path(Uuid::new_v4().to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"productTypes": ["switch"]}).to_string()),
        )
        .await
        .is_err());
        assert!(controller_connection_add_devices(
            State(Arc::clone(&pg_state)),
            Path(conn_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({"productTypes": ["switch"], "probeId": Uuid::new_v4().to_string()})
                    .to_string()
            ),
        )
        .await
        .is_err());
        let Json(asked) = controller_connection_add_devices(
            State(Arc::clone(&pg_state)),
            Path(conn_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({"productTypes": ["switch"], "probeId": probe_id.to_string()}).to_string(),
            ),
        )
        .await?;
        assert!(asked["lastDeviceAdd"].is_object());

        // run_site_assignment_rule (overwrite=false then overwrite=true)
        let Json(sr1) = run_site_assignment_rule(
            State(Arc::clone(&pg_state)),
            Path(target_rule.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"overwriteExisting": false}).to_string()),
        )
        .await?;
        assert_eq!(sr1["devicesAssigned"], 1);
        assert_eq!(sr1["devicesAlreadyInRuleSite"], 1);
        assert_eq!(sr1["devicesSkippedAlreadyInAnotherSite"], 1);
        assert_eq!(sr1["devicesClaimedByHigherPriorityRule"], 1);
        let Json(sr2) = run_site_assignment_rule(
            State(Arc::clone(&pg_state)),
            Path(target_rule.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"overwriteExisting": true}).to_string()),
        )
        .await?;
        assert_eq!(sr2["devicesAssigned"], 1);

        // run_label_rule
        let Json(lr) = run_label_rule(
            State(Arc::clone(&pg_state)),
            Path(label_rule.to_string()),
            headers,
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        assert_eq!(lr["devicesLabeled"], 4);

        Ok(())
    }
}
