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
            post(k8s_ai_access_status),
        )
        .route(
            "/kubernetes-cluster/ai-access/test",
            post(k8s_ai_access_test),
        )
        .route(
            "/kubernetes-cluster/ai-access/reset-agent",
            post(k8s_ai_access_reset_agent),
        )
        .route(
            "/kubernetes-cluster/ai-access/logs",
            post(k8s_ai_access_logs),
        )
        .route(
            "/kubernetes-cluster/ai-access/insights",
            post(k8s_ai_access_insights),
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
    assert_can_read("InventoryItem", &props)?;
    let hosts = state.store.list_hosts(&project_id).await?;
    let devices = state.store.list_network_devices(&project_id).await?;
    let sites = state.store.list_network_sites(&project_id).await?;

    let mut total: i64 = (hosts.len() + devices.len() + sites.len()) as i64;
    let mut discovered: i64 = 0;
    let mut mirrored: i64 = 0;
    let mut manual: i64 = 0;
    let mut stale: i64 = 0;
    let mut counts_by_type = Map::new();
    let mut recently_added: Vec<Value> = Vec::new();

    if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), uuid::Uuid::parse_str(&project_id)) {
        let group_rows: Vec<(String, i64, i64, i64, i64, i64)> = sqlx::query_as(
            r#"SELECT "entityType",
                      COUNT(*)::bigint AS total,
                      COUNT(*) FILTER (WHERE "source" = 'discovered')::bigint AS discovered,
                      COUNT(*) FILTER (WHERE "source" = 'inventory')::bigint AS mirrored,
                      COUNT(*) FILTER (WHERE "source" = 'manual')::bigint AS manual,
                      COUNT(*) FILTER (WHERE "source" = 'discovered' AND "lastSeenAt" IS NOT NULL AND "lastSeenAt" < NOW() - INTERVAL '7 days')::bigint AS stale
               FROM "InventoryItem"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "isArchived" = FALSE
               GROUP BY "entityType""#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Failed querying inventory overview groups: {e}")))?;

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
                 AND "deletedAt" IS NULL
                 AND "isArchived" = FALSE
               ORDER BY "createdAt" DESC
               LIMIT 10"#,
        )
        .bind(pid)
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
    let sites = state.store.list_network_sites(&project_id).await?;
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
    assert_can_read("Host", &props)?;
    let (hosts, is_truncated) = state
        .store
        .list_hosts_needing_attention(&project_id)
        .await?;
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

pub(super) const AI_AGENT_ONLINE_WINDOW_MINUTES: i64 = 5;
pub(super) const CLOUD_AI_AGENT_MAX_PENDING_KEYS: usize = 5;

pub(super) fn build_ai_agent_gaps(
    registered: bool,
    online: bool,
    refused_reason: Option<&str>,
    posture: Option<&Value>,
) -> Vec<Value> {
    let mut gaps = Vec::new();
    if !registered {
        gaps.push(json!({
            "code": "agent-not-registered",
            "severity": "warning",
            "message": "No AI agent has registered for this resource yet.",
        }));
    } else if !online {
        gaps.push(json!({
            "code": "agent-offline",
            "severity": "warning",
            "message": "AI agent is registered but has not sent a recent heartbeat.",
        }));
    }
    if let Some(reason) = refused_reason.map(str::trim).filter(|s| !s.is_empty()) {
        gaps.push(json!({
            "code": "registration-refused",
            "severity": "error",
            "message": reason,
        }));
    }
    if registered && posture.is_none_or(Value::is_null) {
        gaps.push(json!({
            "code": "posture-unavailable",
            "severity": "info",
            "message": "AI agent has not reported its capability posture yet.",
        }));
    }
    gaps
}

pub(super) fn mint_cloud_ai_agent_key(account_id: &str) -> (String, String) {
    let mut random = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut random);
    let secret = hex::encode(random);
    let key = format!("ouca_{}_{}", account_id.trim().to_ascii_lowercase(), secret);
    let hash = hex::encode(Sha256::digest(key.as_bytes()));
    (key, hash)
}

pub(super) fn append_pending_cloud_ai_agent_key(
    existing: Option<&Value>,
    key_hash: &str,
    maker_user_id: Option<&str>,
    now_iso: &str,
) -> Value {
    let current = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("current"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut pending: Vec<Value> = Vec::with_capacity(CLOUD_AI_AGENT_MAX_PENDING_KEYS);
    let mut new_entry = Map::new();
    new_entry.insert("hash".to_string(), json!(key_hash));
    new_entry.insert("madeAt".to_string(), json!(now_iso));
    if let Some(uid) = maker_user_id.map(str::trim).filter(|s| !s.is_empty()) {
        new_entry.insert("madeByUserId".to_string(), json!(uid.to_ascii_lowercase()));
    }
    pending.push(Value::Object(new_entry));
    if let Some(prev_pending) = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("pending"))
        .and_then(Value::as_array)
    {
        for item in prev_pending {
            if pending.len() >= CLOUD_AI_AGENT_MAX_PENDING_KEYS {
                break;
            }
            if item.get("hash").and_then(Value::as_str) != Some(key_hash) {
                pending.push(item.clone());
            }
        }
    }
    let is_own_key_required = existing
        .and_then(Value::as_object)
        .and_then(|o| o.get("isOwnKeyRequired"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || !current.is_null();
    json!({
        "current": current,
        "pending": pending,
        "isOwnKeyRequired": is_own_key_required,
    })
}

pub(super) async fn persist_cloud_account_agent_key(
    pool: &PgPool,
    project_id: Uuid,
    account_id: Uuid,
    key_hash: &str,
    maker_user_id: Option<&str>,
) -> Result<bool, DomainError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    let existing: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "aiAgentKeys"
           FROM "CloudAccount"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           FOR UPDATE"#,
    )
    .bind(account_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    let Some(stored_keys) = existing else {
        return Ok(false);
    };
    let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let updated_keys =
        append_pending_cloud_ai_agent_key(stored_keys.as_ref(), key_hash, maker_user_id, &now_iso);
    sqlx::query(
        r#"UPDATE "CloudAccount"
           SET "aiAgentKeys" = $3,
               "aiAccessConfiguredAt" = COALESCE("aiAccessConfiguredAt", now()),
               "version" = "version" + 1,
               "updatedAt" = now()
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(account_id)
    .bind(project_id)
    .bind(updated_keys)
    .execute(&mut *tx)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    Ok(true)
}

/// What OneUptime AI did on a cluster or a resource, newest first: its Runner jobs there, each
/// with its AI run's type, as statuses and dates only. Node's AI Logs (`getClusterAiLogs`,
/// `getResourceAiLogs`) read which runs, suggestions and Runner jobs touched the scope as root
/// and returned nothing more of them: never a command's text or output, and a run's TL;DR
/// only beside an incident or alert the caller may read. Those are left out here, as a run's
/// title is.
pub(super) async fn query_ai_logs_for_target(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Option<Uuid>,
    resource_type: Option<&str>,
    resource_id: Option<Uuid>,
) -> Result<(Vec<Value>, Vec<Value>), DomainError> {
    let normalized_rtype = resource_type
        .map(|s| s.trim().to_ascii_lowercase().replace(['-', '_'], ""))
        .unwrap_or_default();
    let job_rows = if let Some(cid) = cluster_id {
        sqlx::query(
            r#"SELECT j."_id", j."aiRunId", j."status", j."origin", j."stepType",
                      j."exitCode", j."createdAt", j."startedAt", j."completedAt",
                      r."runType"
               FROM "RunnerJob" j
               LEFT JOIN "AIRun" r ON r."_id" = j."aiRunId" AND r."deletedAt" IS NULL
               WHERE j."projectId" = $1
                 AND j."kubernetesClusterId" = $2
                 AND j."deletedAt" IS NULL
               ORDER BY j."createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(cid)
        .fetch_all(pool)
        .await
    } else if let Some(rid) = resource_id {
        sqlx::query(
            r#"SELECT j."_id", j."aiRunId", j."status", j."origin", j."stepType",
                      j."exitCode", j."createdAt", j."startedAt", j."completedAt",
                      r."runType"
               FROM "RunnerJob" j
               LEFT JOIN "AIRun" r ON r."_id" = j."aiRunId" AND r."deletedAt" IS NULL
               WHERE j."projectId" = $1
                 AND j."resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE(COALESCE(j."resourceType", ''), '-', ''), '_', '')) = $3)
                 AND j."deletedAt" IS NULL
               ORDER BY j."createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(rid)
        .bind(&normalized_rtype)
        .fetch_all(pool)
        .await
    } else {
        Ok(Vec::new())
    }
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut investigations = Vec::new();
    let mut fixes = Vec::new();
    for row in job_rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId").unwrap_or(None);
        let status: String = row.try_get("status").unwrap_or_default();
        let origin: Option<String> = row.try_get("origin").unwrap_or(None);
        let step_type: Option<String> = row.try_get("stepType").unwrap_or(None);
        let exit_code: Option<i32> = row.try_get("exitCode").unwrap_or(None);
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").unwrap_or(None);
        let started_at: Option<DateTime<Utc>> = row.try_get("startedAt").unwrap_or(None);
        let completed_at: Option<DateTime<Utc>> = row.try_get("completedAt").unwrap_or(None);
        let run_type: Option<String> = row.try_get("runType").unwrap_or(None);

        let entry = json!({
            "_id": id.to_string(),
            "aiRunId": ai_run_id.map(|u| u.to_string()),
            "runType": run_type,
            "status": status,
            "origin": origin,
            "stepType": step_type,
            "exitCode": exit_code,
            "createdAt": created_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "startedAt": started_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "completedAt": completed_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
        });
        let is_fix = run_type.as_deref().is_some_and(|rt| {
            rt.to_ascii_lowercase().contains("remediat") || rt.to_ascii_lowercase().contains("fix")
        }) || origin.as_deref().is_some_and(|o| {
            o.to_ascii_lowercase().contains("remediat") || o.to_ascii_lowercase().contains("fix")
        });
        if is_fix {
            fixes.push(entry);
        } else {
            investigations.push(entry);
        }
    }
    Ok((investigations, fixes))
}

/// The fixes OneUptime AI proposed for a cluster or a resource, newest first, as statuses and
/// dates: Node's AI Insights read them so (`AiActivityInsightsReader.readFixes`: "never a
/// rationale or a command plan"). The preventive findings Node added beside them are the
/// scope's own, read under the caller's own permissions; until they are ported (#14440), none
/// is listed, rather than the project's latest.
pub(super) async fn query_ai_insights_for_target(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Option<Uuid>,
    resource_type: Option<&str>,
    resource_id: Option<Uuid>,
) -> Result<Vec<Value>, DomainError> {
    let normalized_rtype = resource_type
        .map(|s| s.trim().to_ascii_lowercase().replace(['-', '_'], ""))
        .unwrap_or_default();
    let suggestion_rows = if let Some(cid) = cluster_id {
        sqlx::query(
            r#"SELECT "_id", "aiRunId", "status", "suggestionType",
                      "ruleNameSnapshot", "verificationStatus", "createdAt"
               FROM "AutoRemediationSuggestion"
               WHERE "projectId" = $1
                 AND "kubernetesClusterId" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(cid)
        .fetch_all(pool)
        .await
    } else if let Some(rid) = resource_id {
        sqlx::query(
            r#"SELECT "_id", "aiRunId", "status", "suggestionType",
                      "ruleNameSnapshot", "verificationStatus", "createdAt"
               FROM "AutoRemediationSuggestion"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE(COALESCE("resourceType", ''), '-', ''), '_', '')) = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 50"#,
        )
        .bind(project_id)
        .bind(rid)
        .bind(&normalized_rtype)
        .fetch_all(pool)
        .await
    } else {
        Ok(Vec::new())
    }
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let mut insights = Vec::new();
    for row in suggestion_rows {
        let id: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId").unwrap_or(None);
        let status: Option<String> = row.try_get("status").unwrap_or(None);
        let suggestion_type: Option<String> = row.try_get("suggestionType").unwrap_or(None);
        let rule_name: Option<String> = row.try_get("ruleNameSnapshot").unwrap_or(None);
        let verification_status: Option<String> = row.try_get("verificationStatus").unwrap_or(None);
        let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").unwrap_or(None);
        insights.push(json!({
            "_id": id.to_string(),
            "source": "AutoRemediationSuggestion",
            "aiRunId": ai_run_id.map(|u| u.to_string()),
            "status": status,
            "insightType": suggestion_type,
            "title": rule_name,
            "verificationStatus": verification_status,
            "createdAt": created_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
        }));
    }

    Ok(insights)
}

pub(super) async fn k8s_ai_access_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        let alive_cutoff = Utc::now() - chrono::Duration::minutes(AI_AGENT_ONLINE_WINDOW_MINUTES);
        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt",
                      "lastRegisteredAt", "lastRefusedRegistrationAt",
                      "lastRefusedRegistrationReason", "posture"
               FROM "KubernetesAiAgent"
               WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(cid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let (
            registered,
            online,
            agent_version,
            posture,
            last_alive,
            last_registered,
            refused_at,
            refused_reason,
        ) = if let Some(row) = row {
            let conn: String = row.try_get("connectionStatus").unwrap_or_default();
            let ver: Option<String> = row.try_get("agentVersion").unwrap_or(None);
            let alive: Option<DateTime<Utc>> = row.try_get("lastAliveAt").unwrap_or(None);
            let reg: Option<DateTime<Utc>> = row.try_get("lastRegisteredAt").unwrap_or(None);
            let ref_at: Option<DateTime<Utc>> =
                row.try_get("lastRefusedRegistrationAt").unwrap_or(None);
            let ref_reason: Option<String> =
                row.try_get("lastRefusedRegistrationReason").unwrap_or(None);
            let pos: Option<Value> = row.try_get("posture").unwrap_or(None);
            let is_online = conn == "connected" && alive.is_none_or(|t| t >= alive_cutoff);
            (true, is_online, ver, pos, alive, reg, ref_at, ref_reason)
        } else {
            (false, false, None, None, None, None, None, None)
        };
        let status = if online {
            "connected"
        } else if registered {
            "disconnected"
        } else {
            "not-configured"
        };
        let gaps = build_ai_agent_gaps(
            registered,
            online,
            refused_reason.as_deref(),
            posture.as_ref(),
        );
        return Ok(Json(json!({
            "clusterId": cluster_id,
            "connected": online,
            "status": status,
            "agentVersion": agent_version,
            "posture": posture,
            "gaps": gaps,
            "lastAliveAt": last_alive.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRegisteredAt": last_registered.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationAt": refused_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationReason": refused_reason,
            "resetCount": 0,
        })));
    }
    let agent = state
        .store
        .get_resource_ai_agent(&project_id, "kubernetes-cluster", &cluster_id)
        .await?;
    let connected = agent.as_ref().is_some_and(|a| a.connected);
    let registered = agent.is_some();
    let status = if connected {
        "connected"
    } else if registered {
        "disconnected"
    } else {
        "not-configured"
    };
    Ok(Json(json!({
        "clusterId": cluster_id,
        "connected": connected,
        "status": status,
        "agentVersion": Value::Null,
        "posture": Value::Null,
        "gaps": build_ai_agent_gaps(registered, connected, None, None),
        "resetCount": agent.as_ref().map_or(0, |a| a.reset_count),
    })))
}

pub(super) async fn k8s_ai_access_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    check_dynamic_model_permission("KubernetesCluster", &props, DatabaseRequestType::Update)?;
    let results = state
        .cloud_client
        .run_ai_access_test(&project_id, "kubernetes-cluster", &cluster_id)
        .await?;
    Ok(Json(json!({ "clusterId": cluster_id, "results": results })))
}

pub(super) async fn k8s_ai_access_reset_agent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    // A signed-in user only, as Node's `getLoggedInProps`: never an API key.
    assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can reset the Kubernetes AI agent.",
    )?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    let mut agent = state
        .store
        .get_resource_ai_agent(&project_id, "kubernetes-cluster", &cluster_id)
        .await?
        .ok_or_else(|| {
            DomainError::BadData("This cluster has no Kubernetes AI agent to reset.".to_string())
        })?;
    agent.connected = false;
    agent.agent_key_hash = None;
    agent.agent_key_hint = None;
    agent.reset_count = agent.reset_count.saturating_add(1);
    state.store.upsert_resource_ai_agent(agent.clone()).await?;
    if let Some(pool) = state.store.pg_pool() {
        if let (Ok(pid), Ok(cid)) = (Uuid::parse_str(&project_id), Uuid::parse_str(&cluster_id)) {
            let _ = sqlx::query(
                r#"UPDATE "KubernetesCluster"
                   SET "aiAgentResetAt" = now(), "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .bind(pid)
            .execute(pool)
            .await;
        }
    }
    Ok(Json(json!({
        "clusterId": cluster_id,
        "reset": true,
        "resetCount": agent.reset_count,
    })))
}

pub(super) async fn k8s_ai_access_logs(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    let (investigations, fixes) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        query_ai_logs_for_target(pool, pid, Some(cid), None, None).await?
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(Json(
        json!({ "clusterId": cluster_id, "investigations": investigations, "fixes": fixes }),
    ))
}

pub(super) async fn k8s_ai_access_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let cluster_id = parse_uuid(
        payload
            .get("clusterId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("clusterId is required.".to_string()))?,
        "Invalid clusterId.",
    )?;
    assert_can_see(
        &state,
        "KubernetesCluster",
        &cluster_id,
        &project_id,
        &props,
        "Kubernetes cluster not found.",
    )
    .await?;
    let insights = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(&cluster_id)
            .map_err(|_| DomainError::BadData("Invalid clusterId.".to_string()))?;
        query_ai_insights_for_target(pool, pid, Some(cid), None, None).await?
    } else {
        Vec::new()
    };
    Ok(Json(
        json!({ "clusterId": cluster_id, "insights": insights }),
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
