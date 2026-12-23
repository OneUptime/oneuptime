//! Network Devices and Network Sites routes.

use super::*;

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        // Network Devices
        .route(
            "/network-device/{networkDeviceId}/refresh",
            post(network_device_refresh),
        )
        .route(
            "/network-device/{networkDeviceId}/untied-monitors",
            post(network_device_untied_monitors),
        )
        .route(
            "/network-device/{networkDeviceId}/watching-monitors",
            post(network_device_watching_monitors),
        )
        .route("/network-device/topology", post(network_device_topology))
        .route(
            "/network-device/latency-matrix",
            post(network_device_latency_matrix),
        )
        .route("/network-device/summary", post(network_device_summary))
        .route("/network-device/overview", post(network_device_overview))
        // Network Sites
        .route("/network-site/children", post(network_site_children))
        .route("/network-site/map", post(network_site_map))
        .route("/network-site/search", post(network_site_search))
        .route(
            "/network-site/maintenance-windows",
            post(network_site_maintenance_windows),
        )
        .route("/network-site/summary", post(network_site_summary))
        .route(
            "/network-site/device-counts",
            post(network_site_device_counts),
        )
        .route("/network-site/empty-sites", post(network_site_empty_sites))
        .route(
            "/network-site/delete-empty-sites",
            post(network_site_delete_empty_sites),
        )
}

// ============================================================================
// Network Devices, Sites, Discovery, Naming, Controllers, Traffic & Rules
// ============================================================================

pub(super) async fn network_device_refresh(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid networkDeviceId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Network).await?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &NETWORK_DEVICE.names(DatabaseRequestType::Update),
        "Refreshing a network device needs permission to edit network devices.",
    )?;
    rbac::assert_caller_may_update_row(
        &state,
        "NetworkDevice",
        &did,
        &project_id,
        &props,
        "This network device does not exist.",
        "Refreshing a network device needs permission to edit network devices.",
    )
    .await?;

    if let (Some(pool), Ok(pid), Ok(dev_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&did),
    ) {
        let row = sqlx::query(
            r#"SELECT nd."_id", nd."name",
                      COALESCE(nd."monitoringMethod", 'Probe') AS "monitoringMethod",
                      nd."probeId",
                      COALESCE(nd."isPollingEnabled", TRUE) AS "isPollingEnabled",
                      nd."refreshRequestedAt",
                      nd."serialNumber",
                      p."name" AS "probeName"
               FROM "NetworkDevice" nd
               LEFT JOIN "Probe" p ON p."_id" = nd."probeId" AND p."deletedAt" IS NULL
               WHERE nd."_id" = $1 AND nd."projectId" = $2 AND nd."deletedAt" IS NULL"#,
        )
        .bind(dev_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading network device: {e}")))?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;

        let method: String = row
            .try_get("monitoringMethod")
            .unwrap_or_else(|_| "Probe".to_string());
        if method.eq_ignore_ascii_case("Monitor") {
            return Err(DomainError::BadData(
                "This device is monitor-backed, so its status comes from its monitor rather than direct probe polling."
                    .to_string(),
            ));
        }

        let probe_id: Option<Uuid> = row.try_get("probeId").ok().flatten();
        let is_polling_enabled: bool = row.try_get("isPollingEnabled").unwrap_or(true);
        let probe_name: Option<String> = row.try_get("probeName").ok().flatten();
        let serial: Option<String> = row
            .try_get::<Option<String>, _>("serialNumber")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        let prev_refresh: Option<DateTime<Utc>> = row.try_get("refreshRequestedAt").ok().flatten();

        let is_probe_reading = probe_id.is_some() && is_polling_enabled;
        let controller_name: Option<String> = if serial.is_some() {
            sqlx::query_scalar::<_, String>(
                r#"SELECT "name" FROM "NetworkControllerConnection"
                   WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Failed checking controller connection: {e}"))
            })?
        } else {
            None
        };
        let is_controller_reading = controller_name.is_some();

        if !is_probe_reading && !is_controller_reading {
            let reason = if probe_id.is_none() {
                "Assign a probe to this device before refreshing it."
            } else {
                "Direct polling is turned off for this device. Enable polling to refresh it."
            };
            return Err(DomainError::BadData(reason.to_string()));
        }

        let now = Utc::now();
        let was_already_requested = prev_refresh
            .is_some_and(|prev| (now - prev).num_seconds() < 60 && (now - prev).num_seconds() >= 0);

        if !was_already_requested {
            sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "refreshRequestedAt" = $2,
                       "nextPollAt" = to_timestamp(0),
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(dev_uuid)
            .bind(now)
            .execute(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed requesting device refresh: {e}")))?;
        }

        let mut out = Map::new();
        out.insert(
            "requestedAt".to_string(),
            json!(prev_refresh
                .filter(|_| was_already_requested)
                .unwrap_or(now)
                .to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        out.insert("isProbeReading".to_string(), json!(is_probe_reading));
        if let Some(pn) = probe_name {
            out.insert("probeName".to_string(), json!(pn));
        }
        out.insert(
            "isControllerReading".to_string(),
            json!(is_controller_reading),
        );
        if let Some(cn) = controller_name {
            out.insert("controllerName".to_string(), json!(cn));
        }
        out.insert(
            "wasAlreadyRequested".to_string(),
            json!(was_already_requested),
        );
        return Ok(Json(Value::Object(out)));
    }

    let device = state
        .store
        .get_network_device(&project_id, &did)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
    let requested_at = DateTime::<Utc>::from_timestamp_millis(state.now_ms())
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    Ok(Json(json!({
        "requestedAt": requested_at,
        "isProbeReading": true,
        "isControllerReading": false,
        "wasAlreadyRequested": false,
        "networkDeviceId": device.id,
        "status": device.status,
    })))
}

pub(super) async fn network_device_untied_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid networkDeviceId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &did,
        &project_id,
        &props,
        "This network device does not exist.",
    )
    .await?;
    let visible_monitors =
        rbac::visible_ids_for_caller(&state, "Monitor", &project_id, &props, None, 20_000).await?;
    let _device = state
        .store
        .get_network_device(&project_id, &did)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let untied: Vec<Value> = monitors
        .into_iter()
        .filter(|m| {
            m.network_device_id.is_none()
                && visible_monitors.as_ref().is_none_or(|allowed| {
                    Uuid::parse_str(&m.id).is_ok_and(|u| allowed.contains(&u))
                })
        })
        .map(|m| json!({ "id": m.id, "name": m.name }))
        .collect();
    Ok(Json(json!({ "monitors": untied })))
}

pub(super) async fn network_device_watching_monitors(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid networkDeviceId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_see(
        &state,
        "NetworkDevice",
        &did,
        &project_id,
        &props,
        "This network device does not exist.",
    )
    .await?;
    let visible_monitors =
        rbac::visible_ids_for_caller(&state, "Monitor", &project_id, &props, None, 20_000).await?;
    let _device = state
        .store
        .get_network_device(&project_id, &did)
        .await?
        .ok_or_else(|| DomainError::NotFound("Network device not found.".to_string()))?;
    let monitors = state.store.list_monitors_in_project(&project_id).await?;
    let watching: Vec<Value> = monitors
        .into_iter()
        .filter(|m| {
            m.network_device_id
                .as_deref()
                .is_some_and(|nd| nd.eq_ignore_ascii_case(&did))
                && visible_monitors.as_ref().is_none_or(|allowed| {
                    Uuid::parse_str(&m.id).is_ok_and(|u| allowed.contains(&u))
                })
        })
        .map(|m| json!({ "id": m.id, "name": m.name }))
        .collect();
    Ok(Json(json!({ "monitors": watching })))
}

pub(super) async fn network_device_topology(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_devices =
        rbac::visible_ids_for_caller(&state, "NetworkDevice", &project_id, &props, None, 20_000)
            .await?;
    let mut devices = state.store.list_network_devices(&project_id).await?;
    if let Some(ref allowed) = visible_devices {
        devices.retain(|d| Uuid::parse_str(&d.id).is_ok_and(|u| allowed.contains(&u)));
    }
    let visible_id_strs: HashSet<String> =
        devices.iter().map(|d| d.id.to_ascii_lowercase()).collect();
    let mut edges = Vec::new();
    for d in &devices {
        for n in &d.neighbor_device_ids {
            if visible_devices.is_none() || visible_id_strs.contains(&n.to_ascii_lowercase()) {
                edges.push(json!({ "source": d.id, "target": n }));
            }
        }
    }
    let nodes: Vec<Value> = devices
        .into_iter()
        .map(|d| json!({ "id": d.id, "name": d.name, "status": d.status, "siteId": d.site_id }))
        .collect();
    Ok(Json(json!({ "nodes": nodes, "edges": edges })))
}

pub(super) async fn network_device_latency_matrix(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_devices =
        rbac::visible_ids_for_caller(&state, "NetworkDevice", &project_id, &props, None, 20_000)
            .await?;
    let mut matrix = state.store.get_network_latency_matrix(&project_id).await?;
    if let (Some(pool), Ok(pid), Some(allowed_devs)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        visible_devices,
    ) {
        let visible_monitors =
            rbac::visible_ids_if_permitted(&state, "Monitor", &project_id, &props, None, 20_000)
                .await?
                .unwrap_or_default();
        let allowed_dev_vec: Vec<Uuid> = allowed_devs.into_iter().collect();
        let allowed_mon_vec: Vec<Uuid> = visible_monitors.into_iter().collect();
        let permitted_monitor_ids: HashSet<String> =
            if allowed_dev_vec.is_empty() || allowed_mon_vec.is_empty() {
                HashSet::new()
            } else {
                sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "_id" FROM "Monitor"
                       WHERE "projectId" = $1
                         AND "_id" = ANY($2)
                         AND "networkDeviceId" = ANY($3)
                         AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(&allowed_mon_vec)
                .bind(&allowed_dev_vec)
                .fetch_all(pool)
                .await
                .map_err(|e| {
                    DomainError::Internal(format!("Failed filtering latency matrix monitors: {e}"))
                })?
                .into_iter()
                .map(|u| u.to_string())
                .collect()
            };
        if let Some(obj) = matrix.as_object_mut() {
            if let Some(arr) = obj.get_mut("monitors").and_then(Value::as_array_mut) {
                arr.retain(|m| {
                    m.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| permitted_monitor_ids.contains(id))
                });
            }
            let mut active_probes: HashSet<String> = HashSet::new();
            if let Some(arr) = obj.get_mut("cells").and_then(Value::as_array_mut) {
                arr.retain(|c| {
                    let keep = c
                        .get("monitorId")
                        .and_then(Value::as_str)
                        .is_some_and(|id| permitted_monitor_ids.contains(id));
                    if keep {
                        if let Some(pr) = c.get("probeId").and_then(Value::as_str) {
                            active_probes.insert(pr.to_string());
                        }
                    }
                    keep
                });
            }
            if let Some(arr) = obj.get_mut("probes").and_then(Value::as_array_mut) {
                arr.retain(|p| {
                    p.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| active_probes.contains(id))
                });
            }
        }
    }
    Ok(Json(matrix))
}

pub(super) async fn network_device_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_devices =
        rbac::visible_ids_for_caller(&state, "NetworkDevice", &project_id, &props, None, 20_000)
            .await?;
    let mut devices = state.store.list_network_devices(&project_id).await?;
    if let Some(ref allowed) = visible_devices {
        devices.retain(|d| Uuid::parse_str(&d.id).is_ok_and(|u| allowed.contains(&u)));
    }
    let devices_up = devices.iter().filter(|d| d.status == "Up").count();
    let devices_down = devices.iter().filter(|d| d.status == "Down").count();
    let devices_pending = devices.len().saturating_sub(devices_up + devices_down);
    let devices_without_site = devices.iter().filter(|d| d.site_id.is_none()).count();
    let interfaces_down: i64 = if let (Some(pool), Ok(pid)) =
        (state.store.pg_pool(), uuid::Uuid::parse_str(&project_id))
    {
        let allowed_dev_vec: Vec<Uuid> = visible_devices
            .as_ref()
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        if allowed_dev_vec.is_empty() {
            0
        } else {
            sqlx::query_scalar::<_, i64>(
                r#"SELECT COUNT(*)
                   FROM "NetworkInterface"
                   WHERE "projectId" = $1
                     AND "networkDeviceId" = ANY($2)
                     AND "deletedAt" IS NULL
                     AND "isMonitored" = TRUE
                     AND "isOperationallyUp" = FALSE"#,
            )
            .bind(pid)
            .bind(&allowed_dev_vec)
            .fetch_one(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed counting down interfaces: {e}")))?
        }
    } else {
        0
    };
    Ok(Json(json!({
        "devicesUp": devices_up,
        "devicesDown": devices_down,
        "devicesPending": devices_pending,
        "interfacesDown": interfaces_down,
        "totalDevices": devices.len(),
        "devicesWithoutSite": devices_without_site,
        "total": devices.len(),
        "up": devices_up,
        "down": devices_down,
    })))
}

pub(super) async fn network_device_overview(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_devices =
        rbac::visible_ids_for_caller(&state, "NetworkDevice", &project_id, &props, None, 20_000)
            .await?;

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let allowed_dev_vec: Vec<Uuid> = visible_devices
            .as_ref()
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let visible_sites = rbac::visible_ids_if_permitted(
            &state,
            "NetworkSite",
            &project_id,
            &props,
            None,
            20_000,
        )
        .await?
        .unwrap_or_default();
        let allowed_site_vec: Vec<Uuid> = visible_sites.into_iter().collect();
        let visible_endpoints = rbac::visible_ids_if_permitted(
            &state,
            "NetworkEndpoint",
            &project_id,
            &props,
            None,
            20_000,
        )
        .await?
        .unwrap_or_default();
        let endpoint_count = i64::try_from(visible_endpoints.len()).unwrap_or(0);

        let device_rows = if allowed_dev_vec.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"SELECT nd."_id", nd."name", nd."lastSeenAt",
                          COALESCE(nd."interfacesDown", 0) AS "interfacesDown",
                          nd."isReachable", nd."isSnmpReachable",
                          COALESCE(nd."monitoringMethod", 'Probe') AS "monitoringMethod",
                          nd."vendor",
                          ms."isOperationalState"
                   FROM "NetworkDevice" nd
                   LEFT JOIN "MonitorStatus" ms
                     ON ms."_id" = nd."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   WHERE nd."projectId" = $1
                     AND nd."_id" = ANY($2)
                     AND nd."deletedAt" IS NULL
                     AND COALESCE(nd."isArchived", FALSE) = FALSE
                   ORDER BY nd."name" ASC"#,
            )
            .bind(pid)
            .bind(&allowed_dev_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Failed loading network overview devices: {e}"))
            })?
        };

        let mut total = 0usize;
        let mut up = 0usize;
        let mut down = 0usize;
        let mut pending = 0usize;
        let mut snmp_failing = 0usize;
        let mut vendor_counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut attention_devices: Vec<Value> = Vec::new();

        for row in device_rows {
            total += 1;
            let id: Uuid = row.try_get("_id").unwrap_or_else(|_| Uuid::nil());
            let name: String = row.try_get("name").unwrap_or_default();
            let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt").ok().flatten();
            let if_down: i32 = row.try_get("interfacesDown").unwrap_or(0);
            let is_reachable: Option<bool> = row.try_get("isReachable").ok().flatten();
            let is_snmp_ok: Option<bool> = row.try_get("isSnmpReachable").ok().flatten();
            let is_op: Option<bool> = row.try_get("isOperationalState").ok().flatten();
            let method: String = row
                .try_get("monitoringMethod")
                .unwrap_or_else(|_| "Probe".to_string());
            let is_monitor_backed = method.eq_ignore_ascii_case("Monitor");
            if let Ok(Some(v)) = row.try_get::<Option<String>, _>("vendor") {
                let trimmed = v.trim();
                if !trimmed.is_empty() {
                    *vendor_counts.entry(trimmed.to_string()).or_insert(0) += 1;
                }
            }

            let is_down = is_op == Some(false) || is_reachable == Some(false);
            let is_up = !is_down && (is_op == Some(true) || is_reachable == Some(true));
            if is_up {
                up += 1;
            } else if is_down {
                down += 1;
            } else {
                pending += 1;
            }
            let is_snmp_failing = is_snmp_ok == Some(false);
            if is_snmp_failing {
                snmp_failing += 1;
            }

            if (is_down || is_snmp_failing || if_down > 0) && attention_devices.len() < 25 {
                attention_devices.push(json!({
                    "_id": id.to_string(),
                    "name": name,
                    "lastSeenAt": last_seen_at.map(|d| d.to_rfc3339()),
                    "interfacesDown": if_down,
                    "isDown": is_down,
                    "isMonitorBacked": is_monitor_backed,
                    "isSnmpFailing": is_snmp_failing,
                }));
            }
        }

        let interfaces_down: i64 = if allowed_dev_vec.is_empty() {
            0
        } else {
            sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint
                   FROM "NetworkInterface"
                   WHERE "projectId" = $1
                     AND "networkDeviceId" = ANY($2)
                     AND "deletedAt" IS NULL
                     AND "isMonitored" = TRUE
                     AND "isOperationallyUp" = FALSE"#,
            )
            .bind(pid)
            .bind(&allowed_dev_vec)
            .fetch_one(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed counting down interfaces: {e}")))?
        };

        let site_rows = if allowed_site_vec.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"SELECT ns."_id", ns."name", ns."siteType",
                          ms."name" AS "statusName",
                          ms."color" AS "statusColor",
                          ms."isOperationalState"
                   FROM "NetworkSite" ns
                   LEFT JOIN "MonitorStatus" ms
                     ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   WHERE ns."projectId" = $1
                     AND ns."_id" = ANY($2)
                     AND ns."deletedAt" IS NULL
                   ORDER BY ns."name" ASC"#,
            )
            .bind(pid)
            .bind(&allowed_site_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed loading overview sites: {e}")))?
        };

        let site_count = site_rows.len();
        let mut unhealthy_site_count = 0usize;
        let mut attention_sites: Vec<Value> = Vec::new();
        for sr in site_rows {
            let is_op: Option<bool> = sr.try_get("isOperationalState").ok().flatten();
            if is_op == Some(false) {
                unhealthy_site_count += 1;
                if attention_sites.len() < 25 {
                    let id: Uuid = sr.try_get("_id").unwrap_or_else(|_| Uuid::nil());
                    attention_sites.push(json!({
                        "_id": id.to_string(),
                        "name": sr.try_get::<String, _>("name").unwrap_or_default(),
                        "siteType": sr.try_get::<Option<String>, _>("siteType").ok().flatten(),
                        "statusName": sr.try_get::<Option<String>, _>("statusName").ok().flatten(),
                        "statusColor": sr.try_get::<Option<String>, _>("statusColor").ok().flatten(),
                    }));
                }
            }
        }

        let mut vendors: Vec<(String, usize)> = vendor_counts.into_iter().collect();
        vendors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let vendors_json: Vec<Value> = vendors
            .into_iter()
            .take(15)
            .map(|(vendor, count)| json!({ "vendor": vendor, "count": count }))
            .collect();

        return Ok(Json(json!({
            "fleet": {
                "total": total,
                "up": up,
                "down": down,
                "pending": pending,
                "interfacesDown": interfaces_down,
                "snmpFailing": snmp_failing,
            },
            "siteCount": site_count,
            "unhealthySiteCount": unhealthy_site_count,
            "endpointCount": endpoint_count,
            "vendors": vendors_json,
            "attentionDevices": attention_devices,
            "attentionSites": attention_sites,
        })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    let sites = state.store.list_network_sites(&project_id).await?;
    let up = devices.iter().filter(|d| d.status == "Up").count();
    let down = devices.iter().filter(|d| d.status == "Down").count();
    let pending = devices.len().saturating_sub(up + down);
    let attention_devices: Vec<Value> = devices
        .iter()
        .filter(|d| d.status == "Down")
        .map(|d| {
            json!({
                "_id": d.id,
                "name": d.name,
                "lastSeenAt": Value::Null,
                "interfacesDown": 0,
                "isDown": true,
                "isMonitorBacked": false,
                "isSnmpFailing": false,
            })
        })
        .collect();
    Ok(Json(json!({
        "fleet": {
            "total": devices.len(),
            "up": up,
            "down": down,
            "pending": pending,
            "interfacesDown": 0,
            "snmpFailing": 0,
        },
        "siteCount": sites.len(),
        "unhealthySiteCount": 0,
        "endpointCount": 0,
        "vendors": [],
        "attentionDevices": attention_devices,
        "attentionSites": [],
    })))
}

async fn network_site_children_pg(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    props: &InteractionProps,
    visible_sites: Option<&HashSet<Uuid>>,
    parent_uuid: Option<Uuid>,
) -> Result<Json<Value>, DomainError> {
    let allowed_site_vec: Vec<Uuid> = visible_sites
        .map(|s| s.iter().copied().collect())
        .unwrap_or_default();
    if let Some(p_uuid) = parent_uuid {
        if !visible_sites.is_none_or(|s| s.contains(&p_uuid)) {
            return Err(DomainError::NotFound("Network site not found.".to_string()));
        }
    }
    let visible_devices =
        rbac::visible_ids_if_permitted(state, "NetworkDevice", project_id, props, None, 20_000)
            .await?
            .unwrap_or_default();
    let allowed_dev_vec: Vec<Uuid> = visible_devices.into_iter().collect();

    let site_rows = if allowed_site_vec.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"SELECT ns."_id", ns."name", ns."siteType", ns."networkSiteTypeId",
                      ns."parentSiteId", ns."materializedPath", COALESCE(ns."depth", 0) AS "depth",
                      ns."currentMonitorStatusId",
                      ms."name" AS "statusName", ms."color" AS "statusColor",
                      ms."isOperationalState",
                      COALESCE(nst."isUnitLevel", FALSE) AS "isUnitLevel"
               FROM "NetworkSite" ns
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               LEFT JOIN "NetworkSiteType" nst
                 ON nst."_id" = ns."networkSiteTypeId" AND nst."deletedAt" IS NULL
               WHERE ns."projectId" = $1
                 AND ns."_id" = ANY($2)
                 AND ns."deletedAt" IS NULL
               ORDER BY ns."name" ASC"#,
        )
        .bind(pid)
        .bind(&allowed_site_vec)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading network sites: {e}")))?
    };

    struct SiteRowInfo {
        id: Uuid,
        name: String,
        site_type: Option<String>,
        network_site_type_id: Option<Uuid>,
        parent_site_id: Option<Uuid>,
        depth: i32,
        is_unit_level: bool,
        status_json: Value,
    }

    let mut by_id: HashMap<Uuid, SiteRowInfo> = HashMap::new();
    let mut children_of: HashMap<Option<Uuid>, Vec<Uuid>> = HashMap::new();
    for sr in site_rows {
        let Ok(id) = sr.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let parent: Option<Uuid> = sr.try_get("parentSiteId").ok().flatten();
        let st_id: Option<Uuid> = sr.try_get("currentMonitorStatusId").ok().flatten();
        let status_json = match st_id {
            Some(sid) => json!({
                "id": sid.to_string(),
                "name": sr.try_get::<Option<String>, _>("statusName").ok().flatten().unwrap_or_default(),
                "color": sr.try_get::<Option<String>, _>("statusColor").ok().flatten().unwrap_or_else(|| "#6b7280".to_string()),
                "isOperationalState": sr.try_get::<Option<bool>, _>("isOperationalState").ok().flatten().unwrap_or(false),
            }),
            None => Value::Null,
        };
        children_of.entry(parent).or_default().push(id);
        by_id.insert(
            id,
            SiteRowInfo {
                id,
                name: sr.try_get("name").unwrap_or_default(),
                site_type: sr.try_get("siteType").ok().flatten(),
                network_site_type_id: sr.try_get("networkSiteTypeId").ok().flatten(),
                parent_site_id: parent,
                depth: sr.try_get("depth").unwrap_or(0),
                is_unit_level: sr.try_get("isUnitLevel").unwrap_or(false),
                status_json,
            },
        );
    }

    let dev_rows = if allowed_dev_vec.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"SELECT nd."siteId",
                      ms."isOperationalState",
                      nd."isReachable"
               FROM "NetworkDevice" nd
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = nd."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE nd."projectId" = $1
                 AND nd."_id" = ANY($2)
                 AND nd."deletedAt" IS NULL
                 AND COALESCE(nd."isArchived", FALSE) = FALSE"#,
        )
        .bind(pid)
        .bind(&allowed_dev_vec)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site device stats: {e}")))?
    };

    let mut own_counts: HashMap<Option<Uuid>, (usize, usize, usize, usize)> = HashMap::new();
    for dr in dev_rows {
        let sid: Option<Uuid> = dr.try_get("siteId").ok().flatten();
        let is_op: Option<bool> = dr.try_get("isOperationalState").ok().flatten();
        let is_reach: Option<bool> = dr.try_get("isReachable").ok().flatten();
        let entry = own_counts.entry(sid).or_insert((0, 0, 0, 0));
        entry.0 += 1;
        if is_op == Some(false) || is_reach == Some(false) {
            entry.2 += 1;
        } else if is_op == Some(true) || is_reach == Some(true) {
            entry.1 += 1;
        } else {
            entry.3 += 1;
        }
    }

    let mut breadcrumb: Vec<Value> = Vec::new();
    let mut walk = parent_uuid;
    let mut seen = HashSet::new();
    while let Some(cur_id) = walk {
        if !seen.insert(cur_id) {
            break;
        }
        let Some(info) = by_id.get(&cur_id) else {
            break;
        };
        breadcrumb.push(json!({
            "id": info.id.to_string(),
            "name": info.name,
            "siteType": info.site_type,
            "isUnitLevel": info.is_unit_level,
        }));
        walk = info.parent_site_id;
    }
    breadcrumb.reverse();

    let subtree_totals = |root: Uuid| -> (usize, usize) {
        let mut total_d = 0usize;
        let mut down_d = 0usize;
        let mut stack = vec![root];
        let mut visited = HashSet::new();
        while let Some(s) = stack.pop() {
            if !visited.insert(s) {
                continue;
            }
            if let Some(&(t, _, d, _)) = own_counts.get(&Some(s)) {
                total_d += t;
                down_d += d;
            }
            if let Some(kids) = children_of.get(&Some(s)) {
                stack.extend(kids.iter().copied());
            }
        }
        (total_d, down_d)
    };

    let child_ids = children_of.get(&parent_uuid).cloned().unwrap_or_default();
    let child_set: HashSet<Uuid> = child_ids.iter().copied().collect();
    let children: Vec<Value> = child_ids
        .iter()
        .filter_map(|cid| {
            let info = by_id.get(cid)?;
            let own = own_counts.get(&Some(*cid)).copied().unwrap_or((0, 0, 0, 0));
            let (sub_total, sub_down) = subtree_totals(*cid);
            let direct_kids = children_of.get(&Some(*cid)).map_or(0, Vec::len);
            Some(json!({
                "id": info.id.to_string(),
                "name": info.name,
                "siteType": info.site_type,
                "networkSiteTypeId": info.network_site_type_id.map(|u| u.to_string()),
                "isUnitLevel": info.is_unit_level,
                "depth": info.depth,
                "currentMonitorStatus": info.status_json,
                "childCount": direct_kids,
                "deviceCount": sub_total,
                "ownDeviceCount": own.0,
                "unhealthyDeviceCount": sub_down,
            }))
        })
        .collect();

    let link_rows = if child_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"SELECT "_id", "name", "fromSiteId", "toSiteId", "monitorId"
               FROM "NetworkSiteLink"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "fromSiteId" = ANY($2) AND "toSiteId" = ANY($2)"#,
        )
        .bind(pid)
        .bind(&child_ids)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site links: {e}")))?
    };
    let links: Vec<Value> = link_rows
        .into_iter()
        .filter_map(|lr| {
            let from_id: Uuid = lr.try_get("fromSiteId").ok()?;
            let to_id: Uuid = lr.try_get("toSiteId").ok()?;
            if !child_set.contains(&from_id) || !child_set.contains(&to_id) {
                return None;
            }
            Some(json!({
                "id": lr.try_get::<Uuid, _>("_id").ok()?.to_string(),
                "name": lr.try_get::<Option<String>, _>("name").ok().flatten(),
                "fromSiteId": from_id.to_string(),
                "toSiteId": to_id.to_string(),
                "monitorId": lr.try_get::<Option<Uuid>, _>("monitorId").ok().flatten().map(|u| u.to_string()),
            }))
        })
        .collect();

    let (own_t, own_u, own_d, own_p) = own_counts
        .get(&parent_uuid)
        .copied()
        .unwrap_or((0, 0, 0, 0));

    Ok(Json(json!({
        "breadcrumb": breadcrumb,
        "children": children,
        "links": links,
        "ownDeviceStats": {
            "total": own_t,
            "up": own_u,
            "down": own_d,
            "pending": own_p,
        },
        "deviceScope": if parent_uuid.is_some() { "site" } else { "unassigned" },
        "childrenTruncated": false,
        "descendantCountsTruncated": false,
    })))
}

pub(super) async fn network_site_children(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_sites =
        rbac::visible_ids_for_caller(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;
    let parent_id_raw = payload
        .get("siteId")
        .or_else(|| payload.get("parentSiteId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let parent_uuid = parent_id_raw
            .map(|s| {
                parse_uuid(s, "Invalid siteId.").and_then(|u| {
                    Uuid::parse_str(&u)
                        .map_err(|_| DomainError::BadData("Invalid siteId.".to_string()))
                })
            })
            .transpose()?;
        return network_site_children_pg(
            &state,
            pool,
            &project_id,
            pid,
            &props,
            visible_sites.as_ref(),
            parent_uuid,
        )
        .await;
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let children: Vec<Value> = sites
        .iter()
        .filter(|s| s.parent_site_id.as_deref() == parent_id_raw)
        .map(|s| {
            let own_count = devices
                .iter()
                .filter(|d| d.site_id.as_deref() == Some(s.id.as_str()))
                .count();
            json!({
                "id": s.id,
                "name": s.name,
                "siteType": Value::Null,
                "isUnitLevel": false,
                "depth": if s.parent_site_id.is_some() { 1 } else { 0 },
                "currentMonitorStatus": Value::Null,
                "childCount": sites.iter().filter(|c| c.parent_site_id.as_deref() == Some(s.id.as_str())).count(),
                "deviceCount": own_count,
                "ownDeviceCount": own_count,
                "unhealthyDeviceCount": devices.iter().filter(|d| d.site_id.as_deref() == Some(s.id.as_str()) && d.status == "Down").count(),
            })
        })
        .collect();
    let own_devs: Vec<_> = devices
        .iter()
        .filter(|d| d.site_id.as_deref() == parent_id_raw)
        .collect();
    let own_up = own_devs.iter().filter(|d| d.status == "Up").count();
    let own_down = own_devs.iter().filter(|d| d.status == "Down").count();
    let own_pending = own_devs.len().saturating_sub(own_up + own_down);
    Ok(Json(json!({
        "breadcrumb": [],
        "children": children,
        "links": [],
        "ownDeviceStats": {
            "total": own_devs.len(),
            "up": own_up,
            "down": own_down,
            "pending": own_pending,
        },
        "deviceScope": if parent_id_raw.is_some() { "site" } else { "unassigned" },
        "childrenTruncated": false,
        "descendantCountsTruncated": false,
    })))
}

pub(super) async fn network_site_map(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_sites =
        rbac::visible_ids_for_caller(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;
    let mode = payload
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("sites");

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let allowed_site_vec: Vec<Uuid> = visible_sites
            .as_ref()
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let visible_devices = rbac::visible_ids_if_permitted(
            &state,
            "NetworkDevice",
            &project_id,
            &props,
            None,
            20_000,
        )
        .await?
        .unwrap_or_default();
        let allowed_dev_vec: Vec<Uuid> = visible_devices.into_iter().collect();
        let rows = if allowed_site_vec.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"SELECT ns."_id", ns."name", ns."siteType",
                          ns."latitude"::double precision AS "latitude",
                          ns."longitude"::double precision AS "longitude",
                          ns."currentMonitorStatusId",
                          ms."name" AS "statusName", ms."color" AS "statusColor",
                          ms."isOperationalState",
                          (SELECT COUNT(*)::bigint FROM "NetworkDevice" nd
                           WHERE nd."siteId" = ns."_id" AND nd."_id" = ANY($3)
                             AND nd."deletedAt" IS NULL
                             AND COALESCE(nd."isArchived", FALSE) = FALSE) AS "deviceCount"
                   FROM "NetworkSite" ns
                   LEFT JOIN "MonitorStatus" ms
                     ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   WHERE ns."projectId" = $1
                     AND ns."_id" = ANY($2)
                     AND ns."deletedAt" IS NULL
                   ORDER BY ns."name" ASC
                   LIMIT 1000"#,
            )
            .bind(pid)
            .bind(&allowed_site_vec)
            .bind(&allowed_dev_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed reading network site map: {e}")))?
        };

        let mut placed = Vec::new();
        let mut unplaced = Vec::new();
        let mut placed_ids = HashSet::new();
        for r in rows {
            let Ok(id) = r.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let name: String = r.try_get("name").unwrap_or_default();
            let site_type: Option<String> = r.try_get("siteType").ok().flatten();
            let lat: Option<f64> = r.try_get("latitude").ok().flatten();
            let lng: Option<f64> = r.try_get("longitude").ok().flatten();
            let dev_count: i64 = r.try_get("deviceCount").unwrap_or(0);
            let st_id: Option<Uuid> = r.try_get("currentMonitorStatusId").ok().flatten();
            let status_json = match st_id {
                Some(sid) => json!({
                    "id": sid.to_string(),
                    "name": r.try_get::<Option<String>, _>("statusName").ok().flatten().unwrap_or_default(),
                    "color": r.try_get::<Option<String>, _>("statusColor").ok().flatten().unwrap_or_else(|| "#6b7280".to_string()),
                    "isOperationalState": r.try_get::<Option<bool>, _>("isOperationalState").ok().flatten().unwrap_or(false),
                }),
                None => Value::Null,
            };
            match (lat, lng) {
                (Some(la), Some(lo)) => {
                    placed_ids.insert(id);
                    placed.push(json!({
                        "id": id.to_string(),
                        "name": name,
                        "siteType": site_type,
                        "latitude": la,
                        "longitude": lo,
                        "currentMonitorStatus": status_json,
                        "deviceCount": dev_count,
                    }));
                }
                _ => {
                    unplaced.push(json!({
                        "id": id.to_string(),
                        "name": name,
                        "siteType": site_type,
                        "currentMonitorStatus": status_json,
                        "deviceCount": dev_count,
                    }));
                }
            }
        }

        let link_rows = sqlx::query(
            r#"SELECT "_id", "name", "fromSiteId", "toSiteId", "monitorId"
               FROM "NetworkSiteLink"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed reading site map links: {e}")))?;

        let links: Vec<Value> = link_rows
            .into_iter()
            .filter_map(|lr| {
                let from_id: Uuid = lr.try_get("fromSiteId").ok()?;
                let to_id: Uuid = lr.try_get("toSiteId").ok()?;
                if !placed_ids.contains(&from_id) || !placed_ids.contains(&to_id) {
                    return None;
                }
                Some(json!({
                    "id": lr.try_get::<Uuid, _>("_id").ok()?.to_string(),
                    "name": lr.try_get::<Option<String>, _>("name").ok().flatten(),
                    "fromSiteId": from_id.to_string(),
                    "toSiteId": to_id.to_string(),
                    "monitorId": lr.try_get::<Option<Uuid>, _>("monitorId").ok().flatten().map(|u| u.to_string()),
                }))
            })
            .collect();

        return Ok(Json(json!({
            "mode": mode,
            "sites": placed,
            "links": links,
            "unplacedSites": unplaced,
            "isTruncated": false,
        })));
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let mut placed = Vec::new();
    let mut unplaced = Vec::new();
    for s in sites {
        match (s.latitude, s.longitude) {
            (Some(lat), Some(lng)) => placed.push(json!({
                "id": s.id,
                "name": s.name,
                "latitude": lat,
                "longitude": lng,
                "currentMonitorStatus": Value::Null,
                "deviceCount": 0,
            })),
            _ => unplaced.push(json!({
                "id": s.id,
                "name": s.name,
                "currentMonitorStatus": Value::Null,
                "deviceCount": 0,
            })),
        }
    }
    Ok(Json(json!({
        "mode": mode,
        "sites": placed,
        "links": [],
        "unplacedSites": unplaced,
        "isTruncated": false,
    })))
}

pub(super) async fn network_site_search(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_sites =
        rbac::visible_ids_for_caller(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;
    let q = payload
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if q.is_empty() {
        return Ok(Json(json!({
            "results": [],
            "isTruncated": false,
        })));
    }

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let allowed_site_vec: Vec<Uuid> = visible_sites
            .as_ref()
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let rows = if allowed_site_vec.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"SELECT ns."_id", ns."name", ns."siteType", ns."parentSiteId",
                          ns."currentMonitorStatusId",
                          ms."name" AS "statusName", ms."color" AS "statusColor",
                          ms."isOperationalState",
                          COALESCE(nst."isUnitLevel", FALSE) AS "isUnitLevel"
                   FROM "NetworkSite" ns
                   LEFT JOIN "MonitorStatus" ms
                     ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   LEFT JOIN "NetworkSiteType" nst
                     ON nst."_id" = ns."networkSiteTypeId" AND nst."deletedAt" IS NULL
                   WHERE ns."projectId" = $1
                     AND ns."_id" = ANY($2)
                     AND ns."deletedAt" IS NULL
                   ORDER BY ns."name" ASC"#,
            )
            .bind(pid)
            .bind(&allowed_site_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed searching network sites: {e}")))?
        };

        let mut name_parent: HashMap<Uuid, (String, Option<Uuid>)> = HashMap::new();
        for r in &rows {
            if let Ok(id) = r.try_get::<Uuid, _>("_id") {
                name_parent.insert(
                    id,
                    (
                        r.try_get("name").unwrap_or_default(),
                        r.try_get("parentSiteId").ok().flatten(),
                    ),
                );
            }
        }

        let mut results = Vec::new();
        let mut truncated = false;
        for r in rows {
            let name: String = r.try_get("name").unwrap_or_default();
            if !name.to_ascii_lowercase().contains(&q) {
                continue;
            }
            if results.len() >= 50 {
                truncated = true;
                break;
            }
            let Ok(id) = r.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let mut path_parts = Vec::new();
            let mut cur = r.try_get::<Option<Uuid>, _>("parentSiteId").ok().flatten();
            let mut guard = HashSet::new();
            while let Some(pid_cur) = cur {
                if !guard.insert(pid_cur) {
                    break;
                }
                if let Some((pname, pparent)) = name_parent.get(&pid_cur) {
                    path_parts.push(pname.clone());
                    cur = *pparent;
                } else {
                    break;
                }
            }
            path_parts.reverse();
            let st_id: Option<Uuid> = r.try_get("currentMonitorStatusId").ok().flatten();
            let status_json = match st_id {
                Some(sid) => json!({
                    "id": sid.to_string(),
                    "name": r.try_get::<Option<String>, _>("statusName").ok().flatten().unwrap_or_default(),
                    "color": r.try_get::<Option<String>, _>("statusColor").ok().flatten().unwrap_or_else(|| "#6b7280".to_string()),
                    "isOperationalState": r.try_get::<Option<bool>, _>("isOperationalState").ok().flatten().unwrap_or(false),
                }),
                None => Value::Null,
            };
            results.push(json!({
                "id": id.to_string(),
                "name": name,
                "siteType": r.try_get::<Option<String>, _>("siteType").ok().flatten(),
                "isUnitLevel": r.try_get::<bool, _>("isUnitLevel").unwrap_or(false),
                "path": path_parts,
                "currentMonitorStatus": status_json,
            }));
        }

        return Ok(Json(json!({
            "results": results,
            "isTruncated": truncated,
        })));
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let hits: Vec<Value> = sites
        .iter()
        .filter(|s| s.name.to_ascii_lowercase().contains(&q))
        .map(|s| {
            let mut path = Vec::new();
            if let Some(pid_str) = &s.parent_site_id {
                if let Some(parent) = sites.iter().find(|p| p.id == *pid_str) {
                    path.push(parent.name.clone());
                }
            }
            json!({
                "id": s.id,
                "name": s.name,
                "siteType": Value::Null,
                "isUnitLevel": false,
                "path": path,
                "currentMonitorStatus": Value::Null,
            })
        })
        .collect();
    Ok(Json(json!({
        "results": hits,
        "isTruncated": false,
    })))
}

pub(super) async fn network_site_maintenance_windows(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_sites =
        rbac::visible_ids_for_caller(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;
    let mut sites = state.store.list_network_sites(&project_id).await?;
    if let Some(ref allowed) = visible_sites {
        sites.retain(|s| Uuid::parse_str(&s.id).is_ok_and(|u| allowed.contains(&u)));
    }
    let active: Vec<Value> = sites
        .into_iter()
        .filter(|s| s.active_maintenance_windows > 0)
        .map(|s| json!({ "siteId": s.id, "activeWindows": s.active_maintenance_windows }))
        .collect();
    Ok(Json(json!({ "maintenanceWindows": active })))
}

pub(super) async fn network_site_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_sites =
        rbac::visible_ids_for_caller(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let allowed_site_vec: Vec<Uuid> = visible_sites
            .as_ref()
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let visible_devices = rbac::visible_ids_if_permitted(
            &state,
            "NetworkDevice",
            &project_id,
            &props,
            None,
            20_000,
        )
        .await?
        .unwrap_or_default();
        let allowed_dev_vec: Vec<Uuid> = visible_devices.into_iter().collect();

        let rows = if allowed_site_vec.is_empty() {
            Vec::new()
        } else {
            sqlx::query(
                r#"SELECT ns."currentMonitorStatusId", ms."isOperationalState"
                   FROM "NetworkSite" ns
                   LEFT JOIN "MonitorStatus" ms
                     ON ms."_id" = ns."currentMonitorStatusId" AND ms."deletedAt" IS NULL
                   WHERE ns."projectId" = $1
                     AND ns."_id" = ANY($2)
                     AND ns."deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(&allowed_site_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Failed reading network site summary: {e}"))
            })?
        };

        let total_sites = rows.len();
        let mut unhealthy_sites = 0usize;
        let mut sites_with_no_data = 0usize;
        let mut unhealthy_status_ids: BTreeSet<String> = BTreeSet::new();
        for r in rows {
            let st_id: Option<Uuid> = r.try_get("currentMonitorStatusId").ok().flatten();
            let is_op: Option<bool> = r.try_get("isOperationalState").ok().flatten();
            match (st_id, is_op) {
                (None, _) => sites_with_no_data += 1,
                (Some(sid), Some(false)) => {
                    unhealthy_sites += 1;
                    unhealthy_status_ids.insert(sid.to_string());
                }
                _ => {}
            }
        }

        let devices_without_site: i64 = if allowed_dev_vec.is_empty() {
            0
        } else {
            sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "NetworkDevice"
                   WHERE "projectId" = $1
                     AND "_id" = ANY($2)
                     AND "siteId" IS NULL
                     AND "deletedAt" IS NULL
                     AND COALESCE("isArchived", FALSE) = FALSE"#,
            )
            .bind(pid)
            .bind(&allowed_dev_vec)
            .fetch_one(pool)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Failed counting unassigned devices: {e}"))
            })?
        };

        return Ok(Json(json!({
            "totalSites": total_sites,
            "unhealthySites": unhealthy_sites,
            "sitesWithNoData": sites_with_no_data,
            "devicesWithoutSite": devices_without_site,
            "unhealthyStatusIds": unhealthy_status_ids.into_iter().collect::<Vec<_>>(),
        })));
    }

    let sites = state.store.list_network_sites(&project_id).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let devices_without_site = devices.iter().filter(|d| d.site_id.is_none()).count();
    Ok(Json(json!({
        "totalSites": sites.len(),
        "unhealthySites": 0,
        "sitesWithNoData": sites.len(),
        "devicesWithoutSite": devices_without_site,
        "unhealthyStatusIds": [],
    })))
}

pub(super) async fn network_site_device_counts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_sites =
        rbac::visible_ids_for_caller(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
        let allowed_site_vec: Vec<Uuid> = visible_sites
            .as_ref()
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let visible_devices = rbac::visible_ids_if_permitted(
            &state,
            "NetworkDevice",
            &project_id,
            &props,
            None,
            20_000,
        )
        .await?
        .unwrap_or_default();
        let allowed_dev_vec: Vec<Uuid> = visible_devices.into_iter().collect();
        let rows: Vec<(Uuid, i64)> = if allowed_site_vec.is_empty() || allowed_dev_vec.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                r#"SELECT "siteId", COUNT(*)::bigint
                   FROM "NetworkDevice"
                   WHERE "projectId" = $1
                     AND "_id" = ANY($2)
                     AND "siteId" = ANY($3)
                     AND "deletedAt" IS NULL
                     AND COALESCE("isArchived", FALSE) = FALSE
                   GROUP BY "siteId"
                   ORDER BY "siteId" ASC"#,
            )
            .bind(pid)
            .bind(&allowed_dev_vec)
            .bind(&allowed_site_vec)
            .fetch_all(pool)
            .await
            .map_err(|e| DomainError::Internal(format!("Failed reading site device counts: {e}")))?
        };

        let counts: Vec<Value> = rows
            .into_iter()
            .map(|(sid, cnt)| json!({ "siteId": sid.to_string(), "deviceCount": cnt }))
            .collect();
        return Ok(Json(json!({ "counts": counts })));
    }

    let devices = state.store.list_network_devices(&project_id).await?;
    let mut counts_map: BTreeMap<String, usize> = BTreeMap::new();
    for d in devices {
        if let Some(sid) = d.site_id {
            *counts_map.entry(sid).or_insert(0) += 1;
        }
    }
    let counts: Vec<Value> = counts_map
        .into_iter()
        .map(|(sid, cnt)| json!({ "siteId": sid, "deviceCount": cnt }))
        .collect();
    Ok(Json(json!({ "counts": counts })))
}

pub(super) async fn network_site_empty_sites(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_sites =
        rbac::visible_ids_for_caller(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;
    let empty: Vec<Value> = state
        .store
        .list_empty_network_sites(&project_id)
        .await?
        .into_iter()
        .filter(|(id, _)| {
            visible_sites
                .as_ref()
                .is_none_or(|allowed| Uuid::parse_str(id).is_ok_and(|u| allowed.contains(&u)))
        })
        .map(|(id, name)| json!({ "id": id, "name": name }))
        .collect();
    Ok(Json(json!({ "sites": empty })))
}

pub(super) async fn network_site_delete_empty_sites(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::Network).await?;
    assert_permitted_in_project(
        &props,
        &project_id,
        NETWORK_SITE_DELETE_PERMISSIONS,
        DELETE_EMPTY_SITES_REFUSED_MESSAGE,
    )?;
    let site_ids = parse_delete_empty_site_ids(&payload)?;
    let asked = site_ids.len();
    let mut deletable_ids = Vec::with_capacity(site_ids.len());
    for sid in site_ids {
        if rbac::caller_can_delete_row(&state, "NetworkSite", &sid, &project_id, &props).await? {
            deletable_ids.push(sid);
        }
    }
    let deleted = if deletable_ids.is_empty() {
        0
    } else {
        state
            .store
            .delete_empty_network_sites(&project_id, &deletable_ids)
            .await?
    };
    Ok(Json(json!({
        "deletedCount": deleted,
        "keptCount": asked.saturating_sub(deleted),
    })))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{
        CoreDomainConfig, CoreStore, InMemoryCoreStore, NetworkDeviceRecord, NetworkSiteRecord,
    };
    use crate::NetworkInventoryStore;
    use axum::http::HeaderValue;
    use ou_base_api::{
        AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
    };
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn make_state(
        project_id: &str,
        user_id: &str,
        store: Arc<dyn CoreStore>,
    ) -> Result<(Arc<CoreDomainState>, HeaderMap), Box<dyn std::error::Error>> {
        let resolver = Arc::new(InMemoryAuthResolver::new("ds-test-key"));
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
            session_id: Some("sess-ds".to_string()),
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
    async fn coverage_push_devices_refresh_overview_and_site_hierarchy_pg() -> TestResult {
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let mem_dev = Uuid::new_v4();
        let mem_site = Uuid::new_v4();

        // In-memory paths first
        let mem = Arc::new(InMemoryCoreStore::new());
        mem.insert_network_site(NetworkSiteRecord {
            id: mem_site.to_string(),
            project_id: pid.to_string(),
            name: "MemHQ".to_string(),
            parent_site_id: None,
            latitude: Some(37.7),
            longitude: Some(-122.4),
            active_maintenance_windows: 0,
        });
        mem.upsert_network_device(NetworkDeviceRecord {
            id: mem_dev.to_string(),
            project_id: pid.to_string(),
            name: "MemSW".to_string(),
            ip_address: "10.0.0.1".to_string(),
            status: "Down".to_string(),
            site_id: Some(mem_site.to_string()),
            latency_ms: 1.5,
            ..NetworkDeviceRecord::default()
        })
        .await?;
        let (mem_state, headers) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            mem as Arc<dyn CoreStore>,
        )?;
        let _ = network_device_refresh(
            State(Arc::clone(&mem_state)),
            Path(mem_dev.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let _ = network_device_overview(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let _ = network_site_children(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let _ = network_site_map(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let _ = network_site_search(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"query": "Mem"}).to_string()),
        )
        .await?;

        // Real PG paths
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let sfx = pid.simple().to_string();
        let probe_id = Uuid::new_v4();
        let op_status = Uuid::new_v4();
        let down_status = Uuid::new_v4();
        let root_site = Uuid::new_v4();
        let child_a = Uuid::new_v4();
        let child_b = Uuid::new_v4();
        let dev_monitor = Uuid::new_v4();
        let dev_noprobe = Uuid::new_v4();
        let dev_poll_off = Uuid::new_v4();
        let dev_ready = Uuid::new_v4();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'NetDS', $2, 1)"#)
            .bind(pid).bind(format!("nds-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'EdgeProbe', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("ep-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkControllerConnection" ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version") VALUES ($1, $2, 'MerakiHQ', 'Meraki', TRUE, '{}', 1)"#)
            .bind(Uuid::new_v4()).bind(pid).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version") VALUES ($1, $2, 'Up', $3, '#00ff00', 1, TRUE, 1)"#)
            .bind(op_status).bind(pid).bind(format!("up-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version") VALUES ($1, $2, 'Down', $3, '#ff0000', 2, FALSE, 1)"#)
            .bind(down_status).bind(pid).bind(format!("dn-{sfx}")).execute(&pool).await?;

        sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "currentMonitorStatusId", "latitude", "longitude", "version") VALUES ($1, $2, 'Campus', $3, $4, 37.7, -122.4, 1)"#)
            .bind(root_site).bind(pid).bind(format!("cam-{sfx}")).bind(down_status).execute(&pool).await?;
        for (cid, nm) in [(child_a, "BldgA"), (child_b, "BldgB")] {
            sqlx::query(r#"INSERT INTO "NetworkSite" ("_id", "projectId", "parentSiteId", "name", "slug", "currentMonitorStatusId", "version") VALUES ($1, $2, $3, $4, $5, $6, 1)"#)
                .bind(cid).bind(pid).bind(root_site).bind(nm).bind(format!("{nm}-{}", cid.simple())).bind(op_status)
                .execute(&pool).await?;
        }
        sqlx::query(r#"INSERT INTO "NetworkSiteLink" ("_id", "projectId", "name", "fromSiteId", "toSiteId", "version") VALUES ($1, $2, 'Fiber', $3, $4, 1)"#)
            .bind(Uuid::new_v4()).bind(pid).bind(child_a).bind(child_b).execute(&pool).await?;

        // 4 devices covering refresh branches + overview stats
        sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "siteId", "name", "slug", "hostname", "monitoringMethod", "isReachable", "vendor", "isArchived", "version") VALUES ($1, $2, $3, 'mon-dev', $4, '10.0.0.1', 'Monitor', TRUE, 'Cisco', FALSE, 1)"#)
            .bind(dev_monitor).bind(pid).bind(child_a).bind(format!("m1-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "siteId", "name", "slug", "hostname", "monitoringMethod", "isReachable", "isSnmpReachable", "vendor", "isArchived", "version") VALUES ($1, $2, $3, 'noprobe-dev', $4, '10.0.0.2', 'Probe', FALSE, FALSE, 'Juniper', FALSE, 1)"#)
            .bind(dev_noprobe).bind(pid).bind(child_a).bind(format!("m2-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "probeId", "siteId", "name", "slug", "hostname", "isPollingEnabled", "isArchived", "version") VALUES ($1, $2, $3, $4, 'polloff-dev', $5, '10.0.0.3', FALSE, FALSE, 1)"#)
            .bind(dev_poll_off).bind(pid).bind(probe_id).bind(child_b).bind(format!("m3-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "probeId", "siteId", "name", "slug", "hostname", "isPollingEnabled", "serialNumber", "isReachable", "isArchived", "version") VALUES ($1, $2, $3, $4, 'ready-dev', $5, '10.0.0.4', TRUE, 'Q2HP-0001', TRUE, FALSE, 1)"#)
            .bind(dev_ready).bind(pid).bind(probe_id).bind(child_b).bind(format!("m4-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "NetworkInterface" ("_id", "projectId", "networkDeviceId", "interfaceIndex", "name", "isMonitored", "isOperationallyUp", "version") VALUES ($1, $2, $3, 1, 'eth0', TRUE, FALSE, 1)"#)
            .bind(Uuid::new_v4()).bind(pid).bind(dev_ready).execute(&pool).await?;

        let pg_store = Arc::new(PgCoreStore::new(pool));
        let (pg_state, _) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            pg_store as Arc<dyn CoreStore>,
        )?;

        // Refresh: monitor-backed -> err, no-probe -> err, polling-off -> err, ready -> fresh then already-requested
        assert!(network_device_refresh(
            State(Arc::clone(&pg_state)),
            Path(dev_monitor.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new()
        )
        .await
        .is_err());
        assert!(network_device_refresh(
            State(Arc::clone(&pg_state)),
            Path(dev_noprobe.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new()
        )
        .await
        .is_err());
        assert!(network_device_refresh(
            State(Arc::clone(&pg_state)),
            Path(dev_poll_off.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new()
        )
        .await
        .is_err());
        let Json(r1) = network_device_refresh(
            State(Arc::clone(&pg_state)),
            Path(dev_ready.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        assert_eq!(r1["wasAlreadyRequested"], false);
        assert_eq!(r1["isControllerReading"], true);
        let Json(r2) = network_device_refresh(
            State(Arc::clone(&pg_state)),
            Path(dev_ready.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        assert_eq!(r2["wasAlreadyRequested"], true);

        // Overview + summary + children (root & under Campus) + map + search
        let Json(ov) = network_device_overview(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        assert_eq!(ov["fleet"]["total"], 4);
        assert_eq!(ov["unhealthySiteCount"], 1);
        let _ = network_device_summary(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let Json(kids) = network_site_children(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"siteId": root_site.to_string()}).to_string()),
        )
        .await?;
        assert_eq!(kids["children"].as_array().map(Vec::len), Some(2));
        assert_eq!(kids["links"].as_array().map(Vec::len), Some(1));
        let _ = network_site_map(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let Json(srch) = network_site_search(
            State(Arc::clone(&pg_state)),
            headers,
            Query(HashMap::new()),
            Bytes::from(json!({"query": "Bldg"}).to_string()),
        )
        .await?;
        assert!(srch["results"].is_array());

        Ok(())
    }
}
