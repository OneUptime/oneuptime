//! Network Devices and Network Sites routes.

use super::latency_matrix::network_device_latency_matrix;
use super::overview::{
    network_device_overview, network_device_summary, network_site_device_counts,
    network_site_summary,
};
use super::site_hierarchy::{
    network_site_children, network_site_maintenance_windows, network_site_map, network_site_search,
};
use super::topology::network_device_topology;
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
            Bytes::from(json!({"searchText": "Mem"}).to_string()),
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
            Bytes::from(json!({"searchText": "Bldg"}).to_string()),
        )
        .await?;
        assert_eq!(srch["results"].as_array().map(Vec::len), Some(2));

        Ok(())
    }
}
