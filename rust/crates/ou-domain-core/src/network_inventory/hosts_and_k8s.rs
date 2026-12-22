//! Inventory overview, HostAPI, HostLogSessionAPI, KubernetesResourceAPI, KubernetesClusterAiAccessAPI, and hypervisor/storage/IoT summaries.

use super::*;

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        // Inventory overview
        .route("/inventory-item/overview", post(inventory_overview))
        .route(
            "/inventory-item/placement-options",
            post(inventory_placement_options),
        )
        // HostAPI & HostLogSessionAPI
        .route("/host/needs-attention", post(host_needs_attention))
        .route("/host/{id}/cloud-machine", post(host_cloud_machine))
        .route(
            "/host/{id}/try-collector-config-again",
            post(host_try_collector_config_again),
        )
        .route(
            "/host/{id}/retry-probe-collection",
            post(host_retry_probe_collection),
        )
        .route(
            "/host/of-cloud-resource/{cloudResourceId}",
            post(host_of_cloud_resource),
        )
        .route(
            "/host-log-session/{id}/lines",
            get(host_log_session_lines).post(host_log_session_lines),
        )
        // KubernetesResourceAPI & KubernetesClusterAiAccessAPI
        .route(
            "/kubernetes-resource/inventory-summary/{clusterId}",
            post(k8s_inventory_summary),
        )
        .route(
            "/kubernetes-resource/needs-attention/{clusterId}",
            post(k8s_needs_attention),
        )
        .route("/kubernetes-resource/part/{clusterId}", post(k8s_part))
        .route(
            "/kubernetes-resource/compliance/{clusterId}",
            post(k8s_compliance),
        )
        .route(
            "/kubernetes-resource/latest-pod-metrics-by-namespace/{clusterId}",
            post(k8s_latest_pod_metrics_by_namespace),
        )
        .route(
            "/kubernetes-resource/latest-pod-metrics-by-owner/{clusterId}/{ownerKind}",
            post(k8s_latest_pod_metrics_by_owner),
        )
        .route(
            "/kubernetes-cluster/ai-access/status",
            post(ai_access::k8s_ai_access_status),
        )
        .route(
            "/kubernetes-cluster/ai-access/test",
            post(ai_access::k8s_ai_access_test),
        )
        .route(
            "/kubernetes-cluster/ai-access/reset-agent",
            post(ai_access::k8s_ai_access_reset_agent),
        )
        .route(
            "/kubernetes-cluster/ai-access/logs",
            post(ai_logs_insights::k8s_ai_access_logs),
        )
        .route(
            "/kubernetes-cluster/ai-access/insights",
            post(ai_logs_insights::k8s_ai_access_insights),
        )
        // Other hypervisors / storage / IoT
        .route(
            "/docker-swarm-resource/inventory-summary/{clusterId}",
            post(docker_swarm_summary),
        )
        .route(
            "/proxmox-resource/inventory-summary/{clusterId}",
            post(proxmox_summary),
        )
        .route(
            "/proxmox-resource/remove-node/{clusterId}",
            post(proxmox_remove_node),
        )
        .route(
            "/vmware-resource/inventory-summary/{vcenterId}",
            post(vmware_summary),
        )
        .route(
            "/ceph-resource/inventory-summary/{clusterId}",
            post(ceph_summary),
        )
        .route(
            "/storage-array-resource/inventory-summary/{storageArrayId}",
            post(storage_array_summary),
        )
        .route(
            "/xcp-ng-resource/inventory-summary/{poolId}",
            post(xcp_ng_summary),
        )
        .route(
            "/iot-device/inventory-summary/{fleetId}",
            post(iot_device_summary),
        )
}

// ============================================================================
// Inventory Overview, HostAPI & HostLogSessionAPI
// ============================================================================

pub(super) async fn inventory_overview(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_items =
        rbac::visible_ids_for_caller(&state, "InventoryItem", &project_id, &props, None, 20_000)
            .await?;
    let visible_hosts =
        rbac::visible_ids_if_permitted(&state, "Host", &project_id, &props, None, 20_000).await?;
    let visible_devices =
        rbac::visible_ids_if_permitted(&state, "NetworkDevice", &project_id, &props, None, 20_000)
            .await?;
    let visible_sites =
        rbac::visible_ids_if_permitted(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;

    let mut hosts = state.store.list_hosts(&project_id).await?;
    if let Some(ref allowed) = visible_hosts {
        hosts.retain(|h| Uuid::parse_str(&h.id).is_ok_and(|u| allowed.contains(&u)));
    }
    let mut devices = state.store.list_network_devices(&project_id).await?;
    if let Some(ref allowed) = visible_devices {
        devices.retain(|d| Uuid::parse_str(&d.id).is_ok_and(|u| allowed.contains(&u)));
    }
    let mut sites = state.store.list_network_sites(&project_id).await?;
    if let Some(ref allowed) = visible_sites {
        sites.retain(|s| Uuid::parse_str(&s.id).is_ok_and(|u| allowed.contains(&u)));
    }

    let mut total: i64 = (hosts.len() + devices.len() + sites.len()) as i64;
    let mut discovered: i64 = 0;
    let mut mirrored: i64 = 0;
    let mut manual: i64 = 0;
    let mut stale: i64 = 0;
    let mut counts_by_type = Map::new();
    let mut recently_added: Vec<Value> = Vec::new();

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), uuid::Uuid::parse_str(&project_id)) {
        let allowed_item_ids: Vec<Uuid> = visible_items
            .as_ref()
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        if !allowed_item_ids.is_empty() {
            let group_rows: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(
                r#"SELECT "entityType",
                          COUNT(*)::bigint AS total,
                          COUNT(*) FILTER (WHERE "source" = 'discovered')::bigint AS discovered,
                          COUNT(*) FILTER (WHERE "source" = 'inventory')::bigint AS mirrored,
                          COUNT(*) FILTER (WHERE "source" = 'manual')::bigint AS manual,
                          COUNT(*) FILTER (WHERE "source" = 'discovered' AND "lastSeenAt" IS NOT NULL AND "lastSeenAt" < NOW() - INTERVAL '7 days')::bigint AS stale
                   FROM "InventoryItem"
                   WHERE "projectId" = $1
                     AND "_id" = ANY($2)
                     AND "deletedAt" IS NULL
                     AND "isArchived" = FALSE
                   GROUP BY "entityType""#,
            )
            .bind(pid)
            .bind(&allowed_item_ids)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Failed querying inventory overview groups: {e}"))
            })?;

            if !group_rows.is_empty() {
                total = 0;
                for (entity_type, cnt, disc, mir, man, st) in group_rows {
                    total += cnt;
                    discovered += disc;
                    mirrored += mir;
                    manual += man;
                    stale += st;
                    if !entity_type.is_empty() && cnt > 0 {
                        counts_by_type.insert(entity_type, json!(cnt));
                    }
                }
            }

            type RecentInventoryRow = (
                uuid::Uuid,
                String,
                Option<String>,
                String,
                chrono::DateTime<chrono::Utc>,
            );
            let recent_rows: Vec<RecentInventoryRow> = sqlx::query_as(
                r#"SELECT "_id", "entityType", "displayName", "source", "createdAt"
                   FROM "InventoryItem"
                   WHERE "projectId" = $1
                     AND "_id" = ANY($2)
                     AND "deletedAt" IS NULL
                     AND "isArchived" = FALSE
                   ORDER BY "createdAt" DESC
                   LIMIT 10"#,
            )
            .bind(pid)
            .bind(&allowed_item_ids)
            .fetch_all(pool)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Failed querying recent inventory items: {e}"))
            })?;

            for (id, entity_type, display_name, source, created_at) in recent_rows {
                recently_added.push(json!({
                    "_id": id.to_string(),
                    "entityType": entity_type,
                    "displayName": display_name,
                    "source": source,
                    "createdAt": created_at.to_rfc3339(),
                }));
            }
        }
    }

    if counts_by_type.is_empty() {
        if !hosts.is_empty() {
            counts_by_type.insert("Host".to_string(), json!(hosts.len()));
        }
        if !devices.is_empty() {
            counts_by_type.insert("NetworkDevice".to_string(), json!(devices.len()));
        }
        if !sites.is_empty() {
            counts_by_type.insert("NetworkSite".to_string(), json!(sites.len()));
        }
    }

    Ok(Json(json!({
        "counts": {
            "total": total,
            "discovered": discovered,
            "mirrored": mirrored,
            "manual": manual,
            "stale": stale,
        },
        "countsByType": Value::Object(counts_by_type),
        "recentlyAdded": recently_added,
        "projectId": project_id,
        "hosts": hosts.len(),
        "networkDevices": devices.len(),
        "networkSites": sites.len(),
    })))
}

pub(super) async fn inventory_placement_options(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    assert_can_read("InventoryItem", &props)?;
    let visible_sites =
        rbac::visible_ids_if_permitted(&state, "NetworkSite", &project_id, &props, None, 20_000)
            .await?;
    let mut sites = state.store.list_network_sites(&project_id).await?;
    if let Some(ref allowed) = visible_sites {
        sites.retain(|s| Uuid::parse_str(&s.id).is_ok_and(|u| allowed.contains(&u)));
    }
    let options: Vec<Value> = sites
        .into_iter()
        .map(|s| json!({ "id": s.id, "name": s.name }))
        .collect();
    Ok(Json(json!({ "sites": options })))
}

pub(super) async fn host_needs_attention(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    let visible_hosts =
        rbac::visible_ids_for_caller(&state, "Host", &project_id, &props, None, 20_000).await?;
    let (mut hosts, is_truncated) = state
        .store
        .list_hosts_needing_attention(&project_id)
        .await?;
    if let Some(ref allowed) = visible_hosts {
        hosts.retain(|h| {
            let id_str = h
                .get("_id")
                .or_else(|| h.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("");
            Uuid::parse_str(id_str).is_ok_and(|u| allowed.contains(&u))
        });
    }
    Ok(Json(json!({
        "hosts": hosts,
        "isTruncated": is_truncated,
    })))
}

pub(super) async fn host_cloud_machine(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let hid = parse_uuid(&id, "Invalid host ID.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    // As Node's `CloudHostLinks.vmOfHost`, the host is read as the caller: refused without
    // permission to read hosts, and no machine for a host they do not see (another project's,
    // or one its labels or owners keep from them), as Node answered rather than a 404.
    if !caller_sees(&state, "Host", &hid, &project_id, &props).await? {
        return Ok(Json(json!({ "machine": null })));
    }
    let machine = state
        .store
        .get_host_cloud_machine(&project_id, &hid)
        .await?;
    // As Node's `CloudHostLinks.vmOfHost`, the VM is read as the caller once the host is found
    // to be it: refused without permission to read cloud resources, none where its labels or
    // owners keep it from them.
    let vm = machine
        .as_ref()
        .and_then(|machine| machine.get("cloudResourceId"))
        .and_then(Value::as_str)
        .filter(|vm| !vm.is_empty())
        .map(str::to_string);
    let machine = match vm {
        Some(vm) => {
            if caller_sees(&state, "CloudResource", &vm, &project_id, &props).await? {
                machine
            } else {
                None
            }
        }
        None => None,
    };
    Ok(Json(json!({ "machine": machine })))
}

pub(super) async fn host_try_collector_config_again(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let retry = HostRetry::CollectorConfig;
    Ok(Json(
        infra_inventory::retry_host(&state, retry, &id, &headers, qp, &body).await?,
    ))
}

pub(super) async fn host_retry_probe_collection(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let retry = HostRetry::ProbeCollection;
    Ok(Json(
        infra_inventory::retry_host(&state, retry, &id, &headers, qp, &body).await?,
    ))
}

pub(super) async fn host_of_cloud_resource(
    State(state): State<Arc<CoreDomainState>>,
    Path(cloud_resource_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let crid = parse_uuid(&cloud_resource_id, "Invalid cloudResourceId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    // As Node's `CloudHostLinks.hostOfVm`: the VM is read as the caller, then the host it is,
    // once found, as the caller too.
    if !caller_sees(&state, "CloudResource", &crid, &project_id, &props).await? {
        return Ok(Json(json!({ "host": null })));
    }
    let host = state
        .store
        .get_host_of_cloud_resource(&project_id, &crid)
        .await?;
    let host_id = host
        .as_ref()
        .and_then(|host| host.get("hostId"))
        .and_then(Value::as_str)
        .filter(|host_id| !host_id.is_empty())
        .map(str::to_string);
    let host = match host_id {
        Some(host_id) => {
            if caller_sees(&state, "Host", &host_id, &project_id, &props).await? {
                host
            } else {
                None
            }
        }
        None => None,
    };
    Ok(Json(json!({ "host": host })))
}

pub(super) async fn host_log_session_lines(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&id, "Invalid host log session ID.")?;
    let (project_id, props, _) =
        auth_project_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_see(
        &state,
        "HostLogSession",
        &sid,
        &project_id,
        &props,
        "Host log session not found.",
    )
    .await?;
    let session = state
        .store
        .get_host_log_session(&project_id, &sid)
        .await?
        .ok_or_else(|| DomainError::NotFound("Host log session not found.".to_string()))?;
    if let Some(ch) = state.clickhouse.as_ref() {
        let Some(started_ms) = session.started_at_ms else {
            return Err(DomainError::BadData(
                "This host log session has not started yet.".to_string(),
            ));
        };
        let host_ident = session
            .host_identifier
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DomainError::BadData(
                    "This host log session is missing its host identifier.".to_string(),
                )
            })?;
        let asked_ms = session.created_at_ms.unwrap_or(started_ms);
        let over_ms = session.ended_at_ms.unwrap_or_else(|| state.now_ms());
        let res = query_host_log_session_lines_from_clickhouse(
            ch,
            &project_id,
            &session.id,
            host_ident,
            asked_ms,
            over_ms,
        )
        .await?;
        return Ok(Json(res));
    }
    let host_ident = session
        .host_identifier
        .as_deref()
        .unwrap_or(&session.host_id);
    let content = session.lines.join("\n");
    Ok(Json(json!({
        "fileName": host_log_file_name(host_ident, &session.id),
        "content": content,
        "lineCount": session.lines.len(),
        "isTruncated": false,
    })))
}

// ============================================================================
// KubernetesResourceAPI & KubernetesClusterAiAccessAPI
// ============================================================================

pub(super) async fn k8s_inventory_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_inventory_summary(&st, &cid, &headers, qp, &body).await?,
    ))
}

pub(super) async fn k8s_needs_attention(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_needs_attention(&st, &cid, &headers, qp, &body).await?,
    ))
}

pub(super) async fn k8s_part(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_part(&st, &cid, &headers, qp, &body).await?,
    ))
}

pub(super) async fn k8s_compliance(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_compliance(&st, &cid, &headers, qp, &body).await?,
    ))
}

pub(super) async fn k8s_latest_pod_metrics_by_namespace(
    State(st): State<Arc<CoreDomainState>>,
    Path(cid): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::kubernetes_latest_pod_metrics(&st, &cid, None, &headers, qp, &body)
            .await?,
    ))
}

pub(super) async fn k8s_latest_pod_metrics_by_owner(
    State(state): State<Arc<CoreDomainState>>,
    Path((cluster_id, owner_kind)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let kind = Some(owner_kind.as_str());
    Ok(Json(
        infra_inventory::kubernetes_latest_pod_metrics(
            &state,
            &cluster_id,
            kind,
            &headers,
            qp,
            &body,
        )
        .await?,
    ))
}

// ============================================================================
// Other Hypervisors, Storage & IoT Summaries
// ============================================================================

pub(super) async fn infra_inventory_summary(
    state: Arc<CoreDomainState>,
    platform: InventoryPlatform,
    scope_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::inventory_summary(&state, platform, &scope_id, &headers, qp, &body)
            .await?,
    ))
}

pub(super) async fn docker_swarm_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::DockerSwarm, id, headers, qp, body).await
}

pub(super) async fn proxmox_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::Proxmox, id, headers, qp, body).await
}

pub(super) async fn proxmox_remove_node(
    State(state): State<Arc<CoreDomainState>>,
    Path(cluster_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    Ok(Json(
        infra_inventory::remove_proxmox_node(&state, &cluster_id, &headers, qp, &body).await?,
    ))
}

pub(super) async fn vmware_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::VMware, id, headers, qp, body).await
}

pub(super) async fn ceph_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::Ceph, id, headers, qp, body).await
}

pub(super) async fn storage_array_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let sid = parse_uuid(&id, "Invalid resource scope ID.")?;
    let (project_id, props, _) = auth_project_request(&st, &headers, qp, &body, false).await?;
    assert_can_see(
        &st,
        "StorageArray",
        &sid,
        &project_id,
        &props,
        "Storage Array not found",
    )
    .await?;

    let mut counts_by_kind = Map::new();
    let mut unhealthy_hardware_count: i64 = 0;

    if let (Some(pool), Ok(pid), Ok(array_id)) = (
        st.store.pg_pool(),
        uuid::Uuid::parse_str(&project_id),
        uuid::Uuid::parse_str(&sid),
    ) {
        let kind_rows: Vec<(String, i64)> = sqlx::query_as(
            r#"SELECT "kind", COUNT(*)::bigint
               FROM "StorageArrayResource"
               WHERE "projectId" = $1
                 AND "storageArrayId" = $2
                 AND "deletedAt" IS NULL
               GROUP BY "kind""#,
        )
        .bind(pid)
        .bind(array_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();

        for (kind, cnt) in kind_rows {
            counts_by_kind.insert(kind, json!(cnt));
        }

        unhealthy_hardware_count = sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*)::bigint
               FROM "StorageArrayResource"
               WHERE "projectId" = $1
                 AND "storageArrayId" = $2
                 AND "deletedAt" IS NULL
                 AND "kind" IN ('Hardware', 'Drive', 'Controller')
                 AND LOWER(COALESCE("status", '')) IN ('degraded', 'failed', 'critical', 'faulted', 'unhealthy', 'offline', 'error')"#,
        )
        .bind(pid)
        .bind(array_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
    }

    let count_of = |k: &str| -> i64 { counts_by_kind.get(k).and_then(Value::as_i64).unwrap_or(0) };
    let total_resources: i64 = counts_by_kind.values().filter_map(Value::as_i64).sum();

    Ok(Json(json!({
        "countsByKind": Value::Object(counts_by_kind.clone()),
        "volumeCount": count_of("Volume"),
        "hostCount": count_of("Host"),
        "podCount": count_of("Pod"),
        "hardwareCount": count_of("Hardware"),
        "driveCount": count_of("Drive"),
        "controllerCount": count_of("Controller"),
        "networkInterfaceCount": count_of("NetworkInterface"),
        "directoryCount": count_of("Directory"),
        "fileSystemCount": count_of("FileSystem"),
        "bucketCount": count_of("Bucket"),
        "unhealthyHardwareCount": unhealthy_hardware_count,
        "projectId": project_id,
        "kind": "storage-array",
        "scopeId": sid,
        "totalResources": total_resources,
    })))
}

pub(super) async fn xcp_ng_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::XcpNg, id, headers, qp, body).await
}

pub(super) async fn iot_device_summary(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    infra_inventory_summary(st, InventoryPlatform::IoT, id, headers, qp, body).await
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore};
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
        let resolver = Arc::new(InMemoryAuthResolver::new("hk-test-key"));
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
            session_id: Some("sess-hk".to_string()),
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

    #[test]
    fn coverage_push_ai_agent_gaps_and_key_rotation() {
        let g1 = build_ai_agent_gaps(false, false, Some("bad token"), None);
        assert_eq!(g1.len(), 2);
        let g2 = build_ai_agent_gaps(true, false, None, None);
        assert_eq!(g2.len(), 2);
        let g3 = build_ai_agent_gaps(true, true, None, Some(&json!({"caps": []})));
        assert!(g3.is_empty());

        let (k, h) = mint_cloud_ai_agent_key("ACC-1");
        assert!(k.starts_with("ouca_acc-1_"));
        let mut keys =
            append_pending_cloud_ai_agent_key(None, &h, Some("u-1"), "2026-12-01T00:00:00Z");
        for i in 0..7 {
            keys = append_pending_cloud_ai_agent_key(
                Some(&keys),
                &format!("h-{i}"),
                None,
                "2026-12-01T00:00:00Z",
            );
        }
        assert_eq!(
            keys["pending"].as_array().map(Vec::len),
            Some(CLOUD_AI_AGENT_MAX_PENDING_KEYS)
        );
    }

    #[tokio::test]
    async fn coverage_push_k8s_ai_access_cloud_key_and_logs_insights_pg() -> TestResult {
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        let acct_id = Uuid::new_v4();
        let res_id = Uuid::new_v4();

        // In-memory k8s_ai_access_* paths
        let mem = Arc::new(InMemoryCoreStore::new());
        mem.upsert_resource_ai_agent(ResourceAiAgentRecord {
            project_id: pid.to_string(),
            resource_type: "kubernetes-cluster".to_string(),
            resource_id: cid.to_string(),
            connected: true,
            agent_key_hash: Some("hash".to_string()),
            agent_key_hint: Some("hint".to_string()),
            reset_count: 0,
        })
        .await?;
        let (mem_state, headers) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            mem as Arc<dyn CoreStore>,
        )?;
        let body = Bytes::from(json!({"clusterId": cid.to_string()}).to_string());
        let Json(st_mem) = k8s_ai_access_status(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            body.clone(),
        )
        .await?;
        assert_eq!(st_mem["status"], "connected");
        let _ = k8s_ai_access_logs(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            body.clone(),
        )
        .await?;
        let _ = k8s_ai_access_insights(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            body.clone(),
        )
        .await?;
        let Json(rst) = k8s_ai_access_reset_agent(
            State(Arc::clone(&mem_state)),
            headers.clone(),
            Query(HashMap::new()),
            body.clone(),
        )
        .await?;
        assert_eq!(rst["resetCount"], 1);

        // Real PG paths
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let sfx = pid.simple().to_string();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'HkCo', $2, 1)"#)
            .bind(pid).bind(format!("hk-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug", "clusterIdentifier", "version") VALUES ($1, $2, 'prod-k8s', $3, 'prod-k8s', 1)"#)
            .bind(cid).bind(pid).bind(format!("pk-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "CloudAccount" ("_id", "projectId", "name", "provider", "accountId", "version") VALUES ($1, $2, 'AWS', 'aws', '123456789012', 1)"#)
            .bind(acct_id).bind(pid).execute(&pool).await?;

        // persist_cloud_account_agent_key (missing -> false, existing -> true)
        assert!(
            !persist_cloud_account_agent_key(
                &pool,
                pid,
                Uuid::new_v4(),
                "h0",
                Some(&uid.to_string())
            )
            .await?
        );
        assert!(
            persist_cloud_account_agent_key(&pool, pid, acct_id, "h1", Some(&uid.to_string()))
                .await?
        );

        // Seed KubernetesAiAgent, RunnerJob (investigation + remediation fix), AutoRemediationSuggestion
        sqlx::query(
            r#"INSERT INTO "KubernetesAiAgent"
               ("_id", "projectId", "kubernetesClusterId", "agentVersion", "connectionStatus", "lastAliveAt", "lastRegisteredAt", "posture", "version")
               VALUES ($1, $2, $3, '1.2.3', 'connected', NOW(), NOW(), '{"readOnly": true}'::jsonb, 1)"#,
        )
        .bind(Uuid::new_v4()).bind(pid).bind(cid).execute(&pool).await?;
        for (k_cid, r_id, r_type, origin) in [
            (Some(cid), None, None, "investigation"),
            (Some(cid), None, None, "remediation-fix"),
            (None, Some(res_id), Some("host"), "fix"),
        ] {
            sqlx::query(
                r#"INSERT INTO "RunnerJob"
                   ("_id", "projectId", "kubernetesClusterId", "resourceId", "resourceType",
                    "stepId", "stepType", "script", "timeoutInMs", "claimDeadlineAt", "status", "origin", "version")
                   VALUES ($1, $2, $3, $4, $5, 's1', 'shell', 'echo hi', 5000, NOW() + interval '5 minutes', 'Completed', $6, 1)"#,
            )
            .bind(Uuid::new_v4()).bind(pid).bind(k_cid).bind(r_id).bind(r_type).bind(origin)
            .execute(&pool).await?;
        }
        for (k_cid, r_id, r_type) in [(Some(cid), None, None), (None, Some(res_id), Some("host"))] {
            sqlx::query(
                r#"INSERT INTO "AutoRemediationSuggestion"
                   ("_id", "projectId", "kubernetesClusterId", "resourceId", "resourceType",
                    "executionMode", "status", "suggestionType", "ruleNameSnapshot", "version")
                   VALUES ($1, $2, $3, $4, $5, 'Manual', 'Proposed', 'Restart', 'OOM Rule', 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(k_cid)
            .bind(r_id)
            .bind(r_type)
            .execute(&pool)
            .await?;
        }

        // Direct query_ai_logs_for_target & query_ai_insights_for_target (resource & none branches)
        let (inv_r, fix_r) =
            query_ai_logs_for_target(&pool, pid, None, Some("host"), Some(res_id)).await?;
        assert_eq!((inv_r.len(), fix_r.len()), (0, 1));
        assert_eq!(
            query_ai_logs_for_target(&pool, pid, None, None, None).await?,
            (vec![], vec![])
        );
        assert_eq!(
            query_ai_insights_for_target(&pool, pid, None, Some("host"), Some(res_id))
                .await?
                .len(),
            1
        );
        assert!(query_ai_insights_for_target(&pool, pid, None, None, None)
            .await?
            .is_empty());

        let pg_store = Arc::new(PgCoreStore::new(pool));
        let (pg_state, _) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            pg_store as Arc<dyn CoreStore>,
        )?;
        let Json(st_pg) = k8s_ai_access_status(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            body.clone(),
        )
        .await?;
        assert_eq!(st_pg["status"], "connected");
        let Json(logs_pg) = k8s_ai_access_logs(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            body.clone(),
        )
        .await?;
        assert_eq!(logs_pg["investigations"].as_array().map(Vec::len), Some(1));
        assert_eq!(logs_pg["fixes"].as_array().map(Vec::len), Some(1));
        let Json(ins_pg) = k8s_ai_access_insights(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            body.clone(),
        )
        .await?;
        assert_eq!(ins_pg["insights"].as_array().map(Vec::len), Some(1));
        let _ = inventory_overview(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;

        // k8s_ai_access_reset_agent updates KubernetesCluster.aiAgentResetAt on PG & refuses unknown cluster
        let Json(reset_pg) = k8s_ai_access_reset_agent(
            State(Arc::clone(&pg_state)),
            headers.clone(),
            Query(HashMap::new()),
            body,
        )
        .await?;
        assert_eq!(reset_pg["reset"], true);
        let missing_reset = k8s_ai_access_reset_agent(
            State(Arc::clone(&pg_state)),
            headers,
            Query(HashMap::new()),
            Bytes::from(json!({"clusterId": Uuid::new_v4().to_string()}).to_string()),
        )
        .await;
        assert!(missing_reset.is_err());

        Ok(())
    }
}
