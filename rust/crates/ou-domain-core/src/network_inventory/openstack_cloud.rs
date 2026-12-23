//! OpenStackResourceAPI helpers, route mounting, cloud-action dispatcher, and inventory/capacity actions.

use super::*;

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new();
    // Mount all 20 OpenStack cloud-scoped actions.
    for &action in OPENSTACK_CLOUD_ACTIONS {
        let route_path = format!("/openstack-resource/{action}/{{cloudId}}");
        router = router.route(
            &route_path,
            post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(cloud_id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_openstack_cloud_action(st, action, cloud_id, headers, qp, body).await
                },
            ),
        );
    }
    // Mount all 4 OpenStack resource-scoped actions.
    for &action in OPENSTACK_RESOURCE_ACTIONS {
        let route_path = format!("/openstack-resource/{action}/{{resourceId}}");
        router = router.route(
            &route_path,
            post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(resource_id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_openstack_resource_action(st, action, resource_id, headers, qp, body)
                        .await
                },
            ),
        );
    }
    router
}

pub(super) struct OpenStackCloudActionCtx<'a> {
    pub(super) state: &'a CoreDomainState,
    pub(super) project_id: &'a str,
    pub(super) pool: &'a PgPool,
    pub(super) pid: Uuid,
    pub(super) cid: Uuid,
    pub(super) props: &'a InteractionProps,
    pub(super) payload: &'a Map<String, Value>,
    pub(super) region_filter: &'a Option<String>,
}

// ============================================================================
// OpenStackResourceAPI & OpenStackProjectNoticeAPI (`#14467` Finding 6)
// ============================================================================

pub(super) const OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE: &str =
    "See who this tells first: open its preview again, and turn it on from there.";

pub(super) const OPENSTACK_VALID_KINDS: &[&str] = &[
    "Region",
    "AvailabilityZone",
    "Hypervisor",
    "Instance",
    "Volume",
    "Network",
    "Router",
    "FloatingIp",
    "Project",
    "Service",
    "Api",
    "Flavor",
    "StoragePool",
    "BareMetalNode",
    "ContainerCluster",
    "Stack",
    "LoadBalancer",
    "DatabaseInstance",
    "Share",
    "DnsZone",
    "ObjectContainer",
];

pub(super) fn check_dynamic_model_permission(
    table_name: &str,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<(), DomainError> {
    if let Some(table) = find_table(table_name) {
        let perms = ModelPermissions::for_table(table);
        check_model_permissions(&perms, props, op)?;
    }
    Ok(())
}

pub(super) fn openstack_resource_row_json(row: &sqlx::postgres::PgRow) -> Value {
    json!({
        "_id": row.try_get::<Uuid, _>("_id").map(|u| u.to_string()).unwrap_or_default(),
        "kind": row.try_get::<String, _>("kind").unwrap_or_default(),
        "externalId": row.try_get::<String, _>("externalId").unwrap_or_default(),
        "name": row.try_get::<Option<String>, _>("name").unwrap_or(None),
        "regionName": row.try_get::<Option<String>, _>("regionName").unwrap_or(None),
        "availabilityZone": row.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
        "hypervisorName": row.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
        "openStackProjectId": row.try_get::<Option<String>, _>("openStackProjectId").unwrap_or(None),
        "status": row.try_get::<Option<String>, _>("status").unwrap_or(None),
        "adminState": row.try_get::<Option<String>, _>("adminState").unwrap_or(None),
        "disabledReason": row.try_get::<Option<String>, _>("disabledReason").unwrap_or(None),
        "vcpuCapacity": row.try_get::<Option<i32>, _>("vcpuCapacity").unwrap_or(None),
        "vcpuAllocated": row.try_get::<Option<i32>, _>("vcpuAllocated").unwrap_or(None),
        "memoryCapacityBytes": row.try_get::<Option<i64>, _>("memoryCapacityBytes").unwrap_or(None),
        "memoryAllocatedBytes": row.try_get::<Option<i64>, _>("memoryAllocatedBytes").unwrap_or(None),
        "diskCapacityBytes": row.try_get::<Option<i64>, _>("diskCapacityBytes").unwrap_or(None),
        "diskAllocatedBytes": row.try_get::<Option<i64>, _>("diskAllocatedBytes").unwrap_or(None),
        "instanceCount": row.try_get::<Option<i32>, _>("instanceCount").unwrap_or(None),
        "facts": row.try_get::<Option<Value>, _>("facts").unwrap_or(None).unwrap_or_else(|| json!({})),
        "lastSeenAt": row.try_get::<Option<DateTime<Utc>>, _>("lastSeenAt").unwrap_or(None).map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
    })
}

pub(super) fn openstack_row_needs_attention(
    status: Option<&str>,
    admin_state: Option<&str>,
    kind: &str,
) -> bool {
    let st = status.unwrap_or("").trim().to_ascii_lowercase();
    let adm = admin_state.unwrap_or("").trim().to_ascii_lowercase();
    if matches!(
        st.as_str(),
        "error"
            | "down"
            | "failed"
            | "degraded"
            | "offline"
            | "unhealthy"
            | "fault"
            | "build_failed"
    ) {
        return true;
    }
    if matches!(adm.as_str(), "disabled" | "maintenance")
        && matches!(kind, "Hypervisor" | "Service" | "BareMetalNode")
    {
        return true;
    }
    false
}

pub(super) fn body_opt_str<'a>(body: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) async fn compute_openstack_blast_radius(
    pool: &PgPool,
    cloud_id: Uuid,
    kind: &str,
    external_id: &str,
) -> Result<Value, DomainError> {
    let part_row = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = $2 AND "externalId" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cloud_id)
    .bind(kind)
    .bind(external_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not read OpenStack resource: {e}")))?;

    let Some(part_row) = part_row else {
        return Err(DomainError::NotFound(
            "OpenStack resource not found.".to_string(),
        ));
    };
    let part = openstack_resource_row_json(&part_row);
    let part_name: Option<String> = part_row.try_get("name").unwrap_or(None);
    let part_region: Option<String> = part_row.try_get("regionName").unwrap_or(None);
    let part_az: Option<String> = part_row.try_get("availabilityZone").unwrap_or(None);
    let part_hyp: Option<String> = part_row.try_get("hypervisorName").unwrap_or(None);
    let part_proj: Option<String> = part_row.try_get("openStackProjectId").unwrap_or(None);

    let affected = sqlx::query(
        r#"SELECT "kind", "openStackProjectId"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "deletedAt" IS NULL
             AND "kind" IN ('Instance', 'Volume', 'Router', 'FloatingIp')
             AND (
               ($2 = 'Hypervisor' AND ("hypervisorName" = $3 OR "hypervisorName" = $4))
               OR ($2 = 'AvailabilityZone' AND "availabilityZone" = COALESCE($5, $3))
               OR ($2 = 'Region' AND "regionName" = COALESCE($6, $3))
               OR ($2 = 'Project' AND "openStackProjectId" = $3)
               OR ($2 = 'Instance' AND "externalId" = $3)
               OR ($2 = 'Network' AND ("facts"->>'networkId' = $3 OR "openStackProjectId" = $7))
               OR ($2 = 'StoragePool' AND ("facts"->>'host' = $3 OR "facts"->>'pool' = $3))
               OR ($2 = 'Service' AND ("hypervisorName" = $4 OR "regionName" = $6))
             )"#,
    )
    .bind(cloud_id)
    .bind(kind)
    .bind(external_id)
    .bind(&part_name)
    .bind(&part_az)
    .bind(&part_region)
    .bind(&part_proj)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut inst_cnt = 0i64;
    let mut vol_cnt = 0i64;
    let mut router_cnt = 0i64;
    let mut fip_cnt = 0i64;
    let mut by_proj: BTreeMap<String, (i64, i64, i64, i64)> = BTreeMap::new();
    for r in affected {
        let k: String = r.try_get("kind").unwrap_or_default();
        let pid: Option<String> = r.try_get("openStackProjectId").unwrap_or(None);
        match k.as_str() {
            "Instance" => inst_cnt += 1,
            "Volume" => vol_cnt += 1,
            "Router" => router_cnt += 1,
            "FloatingIp" => fip_cnt += 1,
            _ => {}
        }
        if let Some(p) = pid.filter(|s| !s.trim().is_empty()) {
            let e = by_proj.entry(p).or_insert((0, 0, 0, 0));
            match k.as_str() {
                "Instance" => e.0 += 1,
                "Volume" => e.1 += 1,
                "Router" => e.2 += 1,
                "FloatingIp" => e.3 += 1,
                _ => {}
            }
        }
    }
    if let Some(p) = part_proj.filter(|s| !s.trim().is_empty()) {
        by_proj.entry(p).or_insert((0, 0, 0, 0));
    }

    let proj_ids: Vec<String> = by_proj.keys().cloned().collect();
    let proj_names: HashMap<String, String> = if proj_ids.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, (String, Option<String>)>(
            r#"SELECT "externalId", "name" FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
                 AND "externalId" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .bind(&proj_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(id, name)| name.map(|n| (id, n)))
        .collect()
    };

    let projects: Vec<Value> = by_proj
        .into_iter()
        .map(|(pid, (i, v, rt, f))| {
            json!({
                "projectId": pid,
                "projectName": proj_names.get(&pid).cloned().unwrap_or_else(|| pid.clone()),
                "instanceCount": i,
                "volumeCount": v,
                "routerCount": rt,
                "floatingIpCount": f,
            })
        })
        .collect();
    let total_projects = projects.len();
    let _ = part_hyp;

    Ok(json!({
        "part": part,
        "instanceCount": inst_cnt,
        "volumeCount": vol_cnt,
        "routerCount": router_cnt,
        "floatingIpCount": fip_cnt,
        "projects": projects,
        "totalProjects": total_projects,
        "isReachKnown": true,
    }))
}

pub(super) async fn handle_openstack_cloud_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    cloud_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid_str = parse_uuid(&cloud_id, "Invalid cloudId.")?;
    let is_write = action == "storage-pool-ceph-confirm";
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, is_write).await?;
    if is_write {
        assert_server_product_is_on(&state, ProductKey::OpenStack).await?;
    }
    check_dynamic_model_permission(
        "OpenStackCloud",
        &props,
        if is_write {
            DatabaseRequestType::Update
        } else {
            DatabaseRequestType::Read
        },
    )?;

    let Some(pool) = state.store.pg_pool() else {
        if is_write {
            return Err(DomainError::BadData(
                "OpenStack inventory updates require PostgreSQL storage.".to_string(),
            ));
        }
        return Ok(Json(match action {
            "inventory-summary" => json!({
                "countsByKind": {},
                "regions": [],
                "availabilityZones": [],
                "hypervisorSummary": { "total": 0, "up": 0, "down": 0 },
                "bareMetalProviderCount": 0,
                "bareMetalProvidersNotListedCount": 0,
                "services": [],
                "closedServices": [],
                "vcpuCapacity": 0,
                "vcpuAllocated": 0,
                "memoryCapacityBytes": 0,
                "memoryAllocatedBytes": 0,
                "diskCapacityBytes": 0,
                "diskAllocatedBytes": 0,
            }),
            "rows" => json!({ "rows": [], "nextExternalId": null }),
            "counts" => json!({ "rows": [] }),
            "project-summaries" => json!({ "summaries": [] }),
            "host-impact" => json!({ "impact": null }),
            "blast-radius" => json!({
                "instanceCount": 0,
                "volumeCount": 0,
                "routerCount": 0,
                "floatingIpCount": 0,
                "projects": [],
                "totalProjects": 0,
                "isReachKnown": false,
            }),
            "needs-attention" => json!({ "items": [] }),
            "usage" => json!({ "rows": [], "totalEstimatedCost": 0.0, "period": null }),
            _ => json!({}),
        }));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(&cid_str)
        .map_err(|_| DomainError::BadData("Invalid cloudId.".to_string()))?;
    rbac::verify_openstack_cloud_for_caller(
        &state,
        pool,
        &project_id,
        pid,
        cid,
        &props,
        if is_write {
            DatabaseRequestType::Update
        } else {
            DatabaseRequestType::Read
        },
    )
    .await?;

    let region_filter = body_opt_str(&payload, "regionName").map(str::to_string);

    let ctx = OpenStackCloudActionCtx {
        state: &state,
        project_id: &project_id,
        pool,
        pid,
        cid,
        props: &props,
        payload: &payload,
        region_filter: &region_filter,
    };

    match action {
        "inventory-summary" => openstack_cloud_inventory_summary(&ctx).await,
        "bare-metal-classes" => openstack_cloud_bare_metal_classes(&ctx).await,
        "bare-metal-failed-nodes" => openstack_cloud_bare_metal_failed_nodes(&ctx).await,
        "needs-attention" => openstack_cloud_needs_attention(&ctx).await,
        "region-summaries" => openstack_cloud_region_summaries(&ctx).await,
        "top-consumers" => openstack_cloud_top_consumers(&ctx).await,
        "blast-radius" => openstack_cloud_blast_radius(&ctx).await,
        "services" => openstack_cloud_services(&ctx).await,
        "rows" => openstack_cloud_rows(&ctx).await,
        "counts" => openstack_cloud_counts(&ctx).await,
        "project-summaries" => openstack_cloud_project_summaries(&ctx).await,
        "project-overview" => openstack_cloud_project_overview(&ctx).await,
        "domain-summaries" => openstack_cloud_domain_summaries(&ctx).await,
        "domain-projects" => openstack_cloud_domain_projects(&ctx).await,
        "topology" => openstack_cloud_topology(&ctx).await,
        "reach-of-instance" => openstack_cloud_reach_of_instance(&ctx).await,
        "host-of-machine" => openstack_cloud_host_of_machine(&ctx).await,
        "kubernetes-cluster-of-magnum-cluster" => {
            openstack_cloud_kubernetes_cluster_of_magnum_cluster(&ctx).await
        }
        "storage-pool-ceph" => openstack_cloud_storage_pool_ceph(&ctx).await,
        "storage-pool-ceph-confirm" => openstack_cloud_storage_pool_ceph_confirm(&ctx).await,
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack cloud action \"{other}\"."
        ))),
    }
}

/// Optional OpenStack services whose exporter reports `status = 'down'` when the configured
/// credential lacks admin permission (`OPENSTACK_OPTIONAL_SERVICES` with `readsDownWhenRefused`).
const OPENSTACK_SERVICES_READ_DOWN_WHEN_REFUSED: [&str; 4] =
    ["dns", "gnocchi", "object-store", "database"];

/// Maximum rows returned for a whole-kind read before summarizing overflow into `leftOut`
/// (`OPENSTACK_WHOLE_KIND_ROWS` in `OpenStackResourceService.ts`).
const OPENSTACK_WHOLE_KIND_ROWS: i64 = 1_000;

/// Allocation warning threshold (`OPENSTACK_ALLOCATION_WARNING_PERCENT` in
/// `OpenStackHealthRules.ts`).
const OPENSTACK_ALLOCATION_WARNING_PERCENT: i64 = 90;

/// Maximum attention rows returned per non-whole kind (`ATTENTION_ROWS_PER_KIND`).
const ATTENTION_ROWS_PER_KIND: usize = 100;

/// Redundant worker binaries always included when summarizing overflowed `Service` rows
/// (`OPENSTACK_REDUNDANT_WORKERS` in `OpenStackHealthRules.ts`).
const OPENSTACK_REDUNDANT_WORKERS: [&str; 3] =
    ["nova-scheduler", "nova-conductor", "ironic-conductor"];

fn escape_ilike(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn is_openstack_api_closed_to_credential(
    name: Option<&str>,
    status: &str,
    facts: Option<&Value>,
) -> bool {
    let Some(svc_name) = name else {
        return false;
    };
    if !status.eq_ignore_ascii_case("down") {
        return false;
    }
    if !OPENSTACK_SERVICES_READ_DOWN_WHEN_REFUSED.contains(&svc_name) {
        return false;
    }
    let has_vouched_at = facts
        .and_then(|f| f.get("vouchedAt"))
        .is_some_and(|v| match v {
            Value::Null => false,
            Value::String(s) => !s.is_empty(),
            Value::Bool(b) => *b,
            _ => true,
        });
    !has_vouched_at
}

pub(super) async fn openstack_cloud_inventory_summary(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let region_filter = ctx.region_filter;
    let rows = sqlx::query(
        r#"SELECT "kind", "regionName", "availabilityZone", "status", "name", "facts",
                  "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes"
           FROM "OpenStackResource"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "regionName" = $3 OR "regionName" IS NULL)"#,
    )
    .bind(pid)
    .bind(cid)
    .bind(region_filter)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack summary query failed: {e}")))?;

    let mut regions: BTreeSet<String> = BTreeSet::new();
    let mut zones: BTreeSet<String> = BTreeSet::new();
    let mut counts_by_kind: BTreeMap<String, i64> = BTreeMap::new();
    let mut services: BTreeSet<String> = BTreeSet::new();
    let mut closed_services: BTreeSet<String> = BTreeSet::new();
    let mut active_instances = 0i64;
    let mut down_services = 0i64;
    let mut vcpu_cap = 0i64;
    let mut vcpu_alloc = 0i64;
    let mut mem_cap = 0i64;
    let mut mem_alloc = 0i64;
    let mut storage_cap = 0i64;
    let mut storage_used = 0i64;

    for r in &rows {
        let kind: String = r.try_get("kind").unwrap_or_default();
        *counts_by_kind.entry(kind.clone()).or_insert(0) += 1;
        if let Some(reg) = r
            .try_get::<Option<String>, _>("regionName")
            .unwrap_or(None)
            .filter(|s| !s.is_empty())
        {
            regions.insert(reg);
        }
        if let Some(az) = r
            .try_get::<Option<String>, _>("availabilityZone")
            .unwrap_or(None)
            .filter(|s| !s.is_empty())
        {
            zones.insert(az);
        }
        let st: String = r
            .try_get::<Option<String>, _>("status")
            .unwrap_or(None)
            .unwrap_or_default();
        match kind.as_str() {
            "Instance" => {
                if st.eq_ignore_ascii_case("active") {
                    active_instances += 1;
                }
            }
            "Api" => {
                let name = r
                    .try_get::<Option<String>, _>("name")
                    .unwrap_or(None)
                    .filter(|s| !s.is_empty());
                let facts: Option<Value> = r.try_get("facts").unwrap_or(None);
                if let Some(ref n) = name {
                    services.insert(n.clone());
                    if is_openstack_api_closed_to_credential(Some(n.as_str()), &st, facts.as_ref())
                    {
                        closed_services.insert(n.clone());
                    }
                }
            }
            "Service" => {
                if st.eq_ignore_ascii_case("down") || st.eq_ignore_ascii_case("error") {
                    down_services += 1;
                }
            }
            "Hypervisor" => {
                vcpu_cap += i64::from(
                    r.try_get::<Option<i32>, _>("vcpuCapacity")
                        .unwrap_or(None)
                        .unwrap_or(0),
                );
                vcpu_alloc += i64::from(
                    r.try_get::<Option<i32>, _>("vcpuAllocated")
                        .unwrap_or(None)
                        .unwrap_or(0),
                );
                mem_cap += r
                    .try_get::<Option<i64>, _>("memoryCapacityBytes")
                    .unwrap_or(None)
                    .unwrap_or(0);
                mem_alloc += r
                    .try_get::<Option<i64>, _>("memoryAllocatedBytes")
                    .unwrap_or(None)
                    .unwrap_or(0);
            }
            "StoragePool" => {
                storage_cap += r
                    .try_get::<Option<i64>, _>("diskCapacityBytes")
                    .unwrap_or(None)
                    .unwrap_or(0);
                storage_used += r
                    .try_get::<Option<i64>, _>("diskAllocatedBytes")
                    .unwrap_or(None)
                    .unwrap_or(0);
            }
            _ => {}
        }
    }
    let k = |name: &str| counts_by_kind.get(name).copied().unwrap_or(0);
    let region_count = (regions.len() as i64).max(k("Region"));
    let az_count = (zones.len() as i64).max(k("AvailabilityZone"));
    let bare_metal_provider_count = k("PlacementProvider");
    let bare_metal_providers_not_listed_count: i64 = if bare_metal_provider_count > 0 {
        sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint
               FROM "OpenStackResource" AS provider
               WHERE provider."projectId" = $1
                 AND provider."openStackCloudId" = $2
                 AND provider."kind" = 'PlacementProvider'
                 AND provider."deletedAt" IS NULL
                 AND ($3::text IS NULL OR provider."regionName" = $3 OR provider."regionName" IS NULL)
                 AND NOT EXISTS (
                   SELECT 1 FROM "OpenStackResource" AS node
                   WHERE node."projectId" = $1
                     AND node."openStackCloudId" = $2
                     AND node."kind" = 'BareMetalNode'
                     AND node."externalId" = provider."name"
                     AND node."deletedAt" IS NULL
                 )"#,
        )
        .bind(pid)
        .bind(cid)
        .bind(region_filter)
        .fetch_one(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "OpenStack bare metal provider summary failed: {e}"
            ))
        })?
    } else {
        0
    };

    Ok(Json(json!({
        "regionCount": region_count,
        "availabilityZoneCount": az_count,
        "hypervisorCount": k("Hypervisor"),
        "instanceCount": k("Instance"),
        "activeInstanceCount": active_instances,
        "volumeCount": k("Volume"),
        "networkCount": k("Network"),
        "routerCount": k("Router"),
        "floatingIpCount": k("FloatingIp"),
        "projectCount": k("Project"),
        "serviceCount": k("Service"),
        "downServiceCount": down_services,
        "vcpuCapacity": vcpu_cap,
        "vcpuAllocated": vcpu_alloc,
        "memoryCapacityBytes": mem_cap,
        "memoryAllocatedBytes": mem_alloc,
        "storageCapacityBytes": storage_cap,
        "storageUsedBytes": storage_used,
        "bareMetalNodeCount": k("BareMetalNode"),
        "bareMetalProviderCount": bare_metal_provider_count,
        "bareMetalProvidersNotListedCount": bare_metal_providers_not_listed_count,
        "containerClusterCount": k("ContainerCluster"),
        "stackCount": k("Stack"),
        "loadBalancerCount": k("LoadBalancer"),
        "databaseInstanceCount": k("DatabaseInstance"),
        "shareCount": k("Share"),
        "dnsZoneCount": k("DnsZone"),
        "objectContainerCount": k("ObjectContainer"),
        "services": services.into_iter().collect::<Vec<_>>(),
        "closedServices": closed_services.into_iter().collect::<Vec<_>>(),
        "countsByKind": counts_by_kind,
    })))
}

pub(super) async fn openstack_cloud_bare_metal_classes(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let region_filter = ctx.region_filter;
    let rows = sqlx::query(
        r#"SELECT COALESCE(NULLIF(TRIM("facts"->>'resourceClass'), ''), 'unclassified') AS "cls",
                  "status", "adminState", "facts"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "kind" = 'BareMetalNode'
             AND "deletedAt" IS NULL
             AND ($2::text IS NULL OR "regionName" = $2)"#,
    )
    .bind(cid)
    .bind(region_filter)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack bare metal query failed: {e}"))
    })?;

    let mut by_cls: BTreeMap<String, (i64, i64, i64, i64, i64)> = BTreeMap::new();
    for r in rows {
        let cls: String = r
            .try_get("cls")
            .unwrap_or_else(|_| "unclassified".to_string());
        let st: String = r
            .try_get::<Option<String>, _>("status")
            .unwrap_or(None)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let adm: String = r
            .try_get::<Option<String>, _>("adminState")
            .unwrap_or(None)
            .unwrap_or_default()
            .to_ascii_lowercase();
        let facts: Value = r
            .try_get::<Option<Value>, _>("facts")
            .unwrap_or(None)
            .unwrap_or(Value::Null);
        let e = by_cls.entry(cls).or_insert((0, 0, 0, 0, 0));
        e.0 += 1;
        if st == "available" {
            e.1 += 1;
        } else if st == "active" {
            e.2 += 1;
        } else if st.contains("fail") || st == "error" {
            e.3 += 1;
        }
        if adm == "maintenance" || facts.get("maintenance") == Some(&Value::Bool(true)) {
            e.4 += 1;
        }
    }
    let classes: Vec<Value> = by_cls
        .into_iter()
        .map(|(cls, (t, av, ac, fl, mn))| {
            json!({
                "resourceClass": cls,
                "totalCount": t,
                "availableCount": av,
                "activeCount": ac,
                "failedCount": fl,
                "maintenanceCount": mn,
            })
        })
        .collect();
    Ok(Json(json!({ "classes": classes })))
}

pub(super) async fn openstack_cloud_bare_metal_failed_nodes(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let region_filter = ctx.region_filter;
    let resource_class = match payload.get("resourceClass") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.len() <= 128 => Some(s.trim().to_string()),
        _ => {
            return Err(DomainError::BadData(
                "resourceClass must be a string up to 128 characters or null.".to_string(),
            ));
        }
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "kind" = 'BareMetalNode'
             AND "deletedAt" IS NULL
             AND (LOWER(COALESCE("status", '')) LIKE '%fail%' OR LOWER(COALESCE("status", '')) = 'error')
             AND ($2::text IS NULL OR "regionName" = $2)
             AND ($3::text IS NULL OR COALESCE("facts"->>'resourceClass', '') = $3)
           ORDER BY "externalId" ASC
           LIMIT 201"#,
    )
    .bind(cid)
    .bind(region_filter)
    .bind(&resource_class)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack failed nodes query failed: {e}")))?;

    let is_truncated = rows.len() > 200;
    let items: Vec<Value> = rows
        .iter()
        .take(200)
        .map(openstack_resource_row_json)
        .collect();
    Ok(Json(json!({ "rows": items, "isTruncated": is_truncated })))
}

/// Port of Node `OpenStackResourceService.readWholeKind`: returns all rows of `kind` up to
/// `whole_kind_limit`, or past that returns the worth-reading rows (`down`/`disabled`, past
/// allocation warning threshold for `Hypervisor`, redundant workers for `Service`, plus `search`)
/// together with `OpenStackRowsLeftOut` summary groups for everything omitted.
pub(super) async fn read_whole_kind(
    pool: &PgPool,
    pid: Uuid,
    cid: Uuid,
    kind: &str,
    region_filter: Option<&str>,
    search: Option<&str>,
    whole_kind_limit: i64,
) -> Result<(Vec<Value>, Vec<Value>), DomainError> {
    let all_rows = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "kind" = $3
             AND "deletedAt" IS NULL
             AND ($4::text IS NULL OR "regionName" = $4)
           ORDER BY "name" ASC NULLS LAST, "externalId" ASC
           LIMIT $5"#,
    )
    .bind(pid)
    .bind(cid)
    .bind(kind)
    .bind(region_filter)
    .bind(whole_kind_limit.saturating_add(1))
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack whole-kind query failed: {e}"))
    })?;

    let is_host = kind == "Hypervisor";
    let is_service = kind == "Service";
    if (all_rows.len() as i64) <= whole_kind_limit || (!is_host && !is_service) {
        let rows = all_rows.iter().map(openstack_resource_row_json).collect();
        return Ok((rows, Vec::new()));
    }

    let search_pattern = search
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", escape_ilike(s)));

    let selected_rows = if is_host {
        sqlx::query(
            r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                      "hypervisorName", "openStackProjectId", "status", "adminState",
                      "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                      "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                      "instanceCount", "facts", "lastSeenAt"
               FROM "OpenStackResource"
               WHERE "projectId" = $1
                 AND "openStackCloudId" = $2
                 AND "kind" = 'Hypervisor'
                 AND "deletedAt" IS NULL
                 AND ($3::text IS NULL OR "regionName" = $3)
                 AND (
                   COALESCE("status", '') = 'down'
                   OR COALESCE("adminState", '') IN ('disabled', 'down')
                   OR ("vcpuAllocated"::bigint * 100 > "vcpuCapacity"::bigint * $4)
                   OR ("memoryAllocatedBytes" * 100 > "memoryCapacityBytes" * $4)
                   OR ("diskAllocatedBytes" * 100 > "diskCapacityBytes" * $4)
                   OR ($5::text IS NOT NULL AND ("name" ILIKE $5 OR "facts"->>'host' ILIKE $5))
                 )
               ORDER BY CASE WHEN "status" = 'down' THEN 0 ELSE 1 END, "name" ASC NULLS LAST
               LIMIT $6"#,
        )
        .bind(pid)
        .bind(cid)
        .bind(region_filter)
        .bind(OPENSTACK_ALLOCATION_WARNING_PERCENT)
        .bind(&search_pattern)
        .bind(whole_kind_limit)
        .fetch_all(pool)
        .await
    } else {
        let redundant: Vec<&str> = OPENSTACK_REDUNDANT_WORKERS.to_vec();
        sqlx::query(
            r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                      "hypervisorName", "openStackProjectId", "status", "adminState",
                      "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                      "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                      "instanceCount", "facts", "lastSeenAt"
               FROM "OpenStackResource"
               WHERE "projectId" = $1
                 AND "openStackCloudId" = $2
                 AND "kind" = 'Service'
                 AND "deletedAt" IS NULL
                 AND ($3::text IS NULL OR "regionName" = $3)
                 AND (
                   COALESCE("status", '') = 'down'
                   OR COALESCE("adminState", '') IN ('disabled', 'down')
                   OR "name" = ANY($4::text[])
                   OR ($5::text IS NOT NULL AND ("name" ILIKE $5 OR "facts"->>'host' ILIKE $5))
                 )
               ORDER BY CASE WHEN "status" = 'down' THEN 0 ELSE 1 END, "name" ASC NULLS LAST
               LIMIT $6"#,
        )
        .bind(pid)
        .bind(cid)
        .bind(region_filter)
        .bind(&redundant)
        .bind(&search_pattern)
        .bind(whole_kind_limit)
        .fetch_all(pool)
        .await
    }
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack whole-kind filtered query failed: {e}"))
    })?;

    let counted_sql = if is_host {
        r#"SELECT "regionName", NULL::text AS "name", NULL::text AS "family",
                  CASE
                    WHEN COALESCE("adminState", '') IN ('disabled', 'down') THEN 'disabled'
                    WHEN "status" = 'down' THEN 'down'
                    ELSE 'up'
                  END AS "state",
                  COUNT(*)::bigint AS "count"
           FROM "OpenStackResource"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "kind" = 'Hypervisor'
             AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "regionName" = $3)
           GROUP BY 1, 2, 3, 4
           ORDER BY 1 NULLS FIRST, 4"#
    } else {
        r#"SELECT "regionName", "name", "facts"->>'family' AS "family",
                  CASE
                    WHEN COALESCE("adminState", '') IN ('disabled', 'down') THEN 'disabled'
                    WHEN "status" = 'down' THEN 'down'
                    ELSE 'up'
                  END AS "state",
                  COUNT(*)::bigint AS "count"
           FROM "OpenStackResource"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "kind" = 'Service'
             AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "regionName" = $3)
           GROUP BY 1, 2, 3, 4
           ORDER BY 1 NULLS FIRST, 2 NULLS FIRST, 3 NULLS FIRST, 4"#
    };

    type WholeKindCountRow = (Option<String>, Option<String>, Option<String>, String, i64);
    let counted: Vec<WholeKindCountRow> = sqlx::query_as(counted_sql)
        .bind(pid)
        .bind(cid)
        .bind(region_filter)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "OpenStack whole-kind leftOut count query failed: {e}"
            ))
        })?;

    type GroupKey = (Option<String>, Option<String>, Option<String>, String);
    let mut read_counts: HashMap<GroupKey, i64> = HashMap::new();
    let mut rows_out = Vec::with_capacity(selected_rows.len());

    for row in &selected_rows {
        let json_row = openstack_resource_row_json(row);
        let region_name: Option<String> = row.try_get("regionName").unwrap_or(None);
        let name: Option<String> = if is_host {
            None
        } else {
            row.try_get("name").unwrap_or(None)
        };
        let facts: Option<Value> = row.try_get("facts").unwrap_or(None);
        let family: Option<String> = if is_host {
            None
        } else {
            facts
                .as_ref()
                .and_then(|f| f.get("family"))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let admin_state: Option<String> = row.try_get("adminState").unwrap_or(None);
        let status: Option<String> = row.try_get("status").unwrap_or(None);
        let state = if matches!(admin_state.as_deref(), Some("disabled" | "down")) {
            "disabled".to_string()
        } else if status.as_deref() == Some("down") {
            "down".to_string()
        } else {
            "up".to_string()
        };
        *read_counts
            .entry((region_name, name, family, state))
            .or_insert(0) += 1;
        rows_out.push(json_row);
    }

    let mut left_out = Vec::new();
    for (region_name, name, family, state, total) in counted {
        let read = read_counts
            .get(&(
                region_name.clone(),
                name.clone(),
                family.clone(),
                state.clone(),
            ))
            .copied()
            .unwrap_or(0);
        let remaining = total.saturating_sub(read);
        if remaining > 0 {
            left_out.push(json!({
                "kind": kind,
                "regionName": region_name,
                "name": name,
                "family": family,
                "state": state,
                "count": remaining,
            }));
        }
    }

    Ok((rows_out, left_out))
}

pub(super) async fn openstack_cloud_needs_attention(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let region_filter = ctx.region_filter;

    let mut totals_by_kind: BTreeMap<String, i64> = BTreeMap::new();
    let mut matched: Vec<Value> = Vec::new();
    let mut left_out: Vec<Value> = Vec::new();

    // Whole-kind reads for Hypervisor and Service match Node `OpenStackResourceService.getAttentionRows`.
    for whole_kind in ["Hypervisor", "Service"] {
        let (rows, omitted) = read_whole_kind(
            pool,
            pid,
            cid,
            whole_kind,
            region_filter.as_deref(),
            None,
            OPENSTACK_WHOLE_KIND_ROWS,
        )
        .await?;
        let omitted_total: i64 = omitted
            .iter()
            .filter_map(|g| g.get("count").and_then(Value::as_i64))
            .sum();
        let kind_total = (rows.len() as i64) + omitted_total;
        if kind_total > 0 {
            totals_by_kind.insert(whole_kind.to_string(), kind_total);
        }
        matched.extend(rows);
        left_out.extend(omitted);
    }

    let other_rows = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "deletedAt" IS NULL
             AND "kind" NOT IN ('Hypervisor', 'Service')
             AND ($3::text IS NULL OR "regionName" = $3)
           ORDER BY "kind" ASC, "externalId" ASC"#,
    )
    .bind(pid)
    .bind(cid)
    .bind(region_filter)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack attention query failed: {e}"))
    })?;

    let mut kept_per_kind: HashMap<String, usize> = HashMap::new();
    for r in &other_rows {
        let kind: String = r.try_get("kind").unwrap_or_default();
        let st: Option<String> = r.try_get("status").unwrap_or(None);
        let adm: Option<String> = r.try_get("adminState").unwrap_or(None);
        if openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind) {
            *totals_by_kind.entry(kind.clone()).or_insert(0) += 1;
            let count = kept_per_kind.entry(kind).or_insert(0);
            if *count < ATTENTION_ROWS_PER_KIND {
                *count += 1;
                matched.push(openstack_resource_row_json(r));
            }
        }
    }

    Ok(Json(json!({
        "rows": matched,
        "totalsByKind": totals_by_kind,
        "leftOut": left_out,
    })))
}

pub(super) async fn openstack_cloud_region_summaries(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let rows = sqlx::query(
        r#"SELECT COALESCE(NULLIF(TRIM("regionName"), ''), 'default') AS "reg",
                  "kind", "status", "vcpuCapacity", "vcpuAllocated",
                  "memoryCapacityBytes", "memoryAllocatedBytes"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack region summaries failed: {e}"))
    })?;

    #[derive(Default)]
    struct RegAcc {
        hypervisors: i64,
        instances: i64,
        active_instances: i64,
        down_services: i64,
        vcpu_cap: i64,
        vcpu_alloc: i64,
        mem_cap: i64,
        mem_alloc: i64,
    }
    let mut by_reg: BTreeMap<String, RegAcc> = BTreeMap::new();
    for r in rows {
        let reg: String = r.try_get("reg").unwrap_or_else(|_| "default".to_string());
        let kind: String = r.try_get("kind").unwrap_or_default();
        let st: String = r
            .try_get::<Option<String>, _>("status")
            .unwrap_or(None)
            .unwrap_or_default();
        let acc = by_reg.entry(reg).or_default();
        match kind.as_str() {
            "Hypervisor" => {
                acc.hypervisors += 1;
                acc.vcpu_cap += i64::from(
                    r.try_get::<Option<i32>, _>("vcpuCapacity")
                        .unwrap_or(None)
                        .unwrap_or(0),
                );
                acc.vcpu_alloc += i64::from(
                    r.try_get::<Option<i32>, _>("vcpuAllocated")
                        .unwrap_or(None)
                        .unwrap_or(0),
                );
                acc.mem_cap += r
                    .try_get::<Option<i64>, _>("memoryCapacityBytes")
                    .unwrap_or(None)
                    .unwrap_or(0);
                acc.mem_alloc += r
                    .try_get::<Option<i64>, _>("memoryAllocatedBytes")
                    .unwrap_or(None)
                    .unwrap_or(0);
            }
            "Instance" => {
                acc.instances += 1;
                if st.eq_ignore_ascii_case("active") {
                    acc.active_instances += 1;
                }
            }
            "Service" if st.eq_ignore_ascii_case("down") || st.eq_ignore_ascii_case("error") => {
                acc.down_services += 1;
            }
            _ => {}
        }
    }
    let regions: Vec<Value> = by_reg
        .into_iter()
        .map(|(reg, a)| {
            json!({
                "regionName": reg,
                "hypervisorCount": a.hypervisors,
                "instanceCount": a.instances,
                "activeInstanceCount": a.active_instances,
                "downServiceCount": a.down_services,
                "vcpuCapacity": a.vcpu_cap,
                "vcpuAllocated": a.vcpu_alloc,
                "memoryCapacityBytes": a.mem_cap,
                "memoryAllocatedBytes": a.mem_alloc,
            })
        })
        .collect();
    Ok(Json(json!({ "regions": regions })))
}

pub(super) async fn openstack_cloud_top_consumers(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let region_filter = ctx.region_filter;
    let rows = sqlx::query(
        r#"SELECT "kind", "externalId", "name", "openStackProjectId",
                  "diskAllocatedBytes", "diskCapacityBytes"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "deletedAt" IS NULL
             AND "kind" IN ('Project', 'Instance', 'Volume')
             AND ($2::text IS NULL OR "regionName" = $2)"#,
    )
    .bind(cid)
    .bind(region_filter)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack top consumers failed: {e}")))?;

    let mut names: HashMap<String, String> = HashMap::new();
    let mut inst_by_proj: HashMap<String, i64> = HashMap::new();
    let mut vol_by_proj: HashMap<String, i64> = HashMap::new();
    for r in rows {
        let kind: String = r.try_get("kind").unwrap_or_default();
        let ext: String = r.try_get("externalId").unwrap_or_default();
        let name: Option<String> = r.try_get("name").unwrap_or(None);
        let os_proj: Option<String> = r.try_get("openStackProjectId").unwrap_or(None);
        match kind.as_str() {
            "Project" => {
                if let Some(n) = name {
                    names.insert(ext, n);
                }
            }
            "Instance" => {
                if let Some(p) = os_proj.filter(|s| !s.is_empty()) {
                    *inst_by_proj.entry(p).or_insert(0) += 1;
                }
            }
            "Volume" => {
                if let Some(p) = os_proj.filter(|s| !s.is_empty()) {
                    let b = r
                        .try_get::<Option<i64>, _>("diskAllocatedBytes")
                        .unwrap_or(None)
                        .or_else(|| {
                            r.try_get::<Option<i64>, _>("diskCapacityBytes")
                                .unwrap_or(None)
                        })
                        .unwrap_or(0);
                    *vol_by_proj.entry(p).or_insert(0) += b;
                }
            }
            _ => {}
        }
    }
    let mut inst_vec: Vec<(String, i64)> = inst_by_proj.into_iter().collect();
    inst_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut vol_vec: Vec<(String, i64)> = vol_by_proj.into_iter().collect();
    vol_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    Ok(Json(json!({
        "projectsByInstances": inst_vec.into_iter().take(20).map(|(pid, count)| json!({
            "projectId": pid,
            "projectName": names.get(&pid).cloned().unwrap_or_else(|| pid.clone()),
            "count": count,
        })).collect::<Vec<_>>(),
        "projectsByVolumeBytes": vol_vec.into_iter().take(20).map(|(pid, bytes)| json!({
            "projectId": pid,
            "projectName": names.get(&pid).cloned().unwrap_or_else(|| pid.clone()),
            "bytes": bytes,
        })).collect::<Vec<_>>(),
    })))
}

pub(super) async fn openstack_cloud_blast_radius(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let kind = body_opt_str(payload, "kind")
        .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
    if !OPENSTACK_VALID_KINDS.contains(&kind) {
        return Err(DomainError::BadData(format!(
            "Unsupported OpenStack resource kind \"{kind}\"."
        )));
    }
    let ext_id = body_opt_str(payload, "externalId")
        .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
    let blast = compute_openstack_blast_radius(pool, cid, kind, ext_id).await?;
    Ok(Json(blast))
}

pub(super) async fn openstack_cloud_services(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let search = body_opt_str(payload, "search").unwrap_or("");
    if search.len() > 255 {
        return Err(DomainError::BadData(
            "search must be at most 255 characters.".to_string(),
        ));
    }
    let (workers, left_out) = read_whole_kind(
        pool,
        pid,
        cid,
        "Service",
        None,
        if search.trim().is_empty() {
            None
        } else {
            Some(search.trim())
        },
        OPENSTACK_WHOLE_KIND_ROWS,
    )
    .await?;
    Ok(Json(json!({ "workers": workers, "leftOut": left_out })))
}

pub(super) async fn openstack_cloud_rows(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let region_filter = ctx.region_filter;
    let kind = body_opt_str(payload, "kind")
        .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
    if !OPENSTACK_VALID_KINDS.contains(&kind) {
        return Err(DomainError::BadData(format!(
            "Unsupported OpenStack resource kind \"{kind}\"."
        )));
    }
    let after_ext = body_opt_str(payload, "afterExternalId").map(str::to_string);
    let status_filter = body_opt_str(payload, "status").map(str::to_string);
    let limit = payload
        .get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(100)
        .clamp(1, 1000);

    let rows = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "kind" = $2
             AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "externalId" > $3)
             AND ($4::text IS NULL OR "regionName" = $4)
             AND ($5::text IS NULL OR LOWER(COALESCE("status", '')) = LOWER($5))
           ORDER BY "externalId" ASC
           LIMIT $6"#,
    )
    .bind(cid)
    .bind(kind)
    .bind(&after_ext)
    .bind(region_filter)
    .bind(&status_filter)
    .bind(limit + 1)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack rows query failed: {e}")))?;

    let has_more = rows.len() as i64 > limit;
    let page: Vec<Value> = rows
        .iter()
        .take(limit as usize)
        .map(openstack_resource_row_json)
        .collect();
    let next_ext = if has_more {
        page.last()
            .and_then(|v| v.get("externalId"))
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };
    Ok(Json(json!({ "rows": page, "nextExternalId": next_ext })))
}

pub(super) async fn openstack_cloud_counts(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let kind = body_opt_str(payload, "kind")
        .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
    let by = body_opt_str(payload, "by")
        .ok_or_else(|| DomainError::BadData("by is required.".to_string()))?;
    let col = match by {
        "status" => "\"status\"",
        "regionName" => "\"regionName\"",
        "availabilityZone" => "\"availabilityZone\"",
        "adminState" => "\"adminState\"",
        "openStackProjectId" => "\"openStackProjectId\"",
        "hypervisorName" => "\"hypervisorName\"",
        _ => {
            return Err(DomainError::BadData(format!(
                "Unsupported counts grouping field \"{by}\"."
            )));
        }
    };
    let sql = format!(
        r#"SELECT COALESCE({col}, '') AS "val", COUNT(*)::bigint AS "cnt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = $2 AND "deletedAt" IS NULL
           GROUP BY {col}
           ORDER BY "cnt" DESC, "val" ASC"#
    );
    let rows: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(cid)
        .bind(kind)
        .fetch_all(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("OpenStack counts query failed: {e}"))
        })?;
    Ok(Json(json!({
        "rows": rows.into_iter().map(|(v, c)| json!({ "value": v, "count": c })).collect::<Vec<_>>()
    })))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore};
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
        let resolver = Arc::new(InMemoryAuthResolver::new("os-cloud-key"));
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
            session_id: Some("sess-osc".to_string()),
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
    async fn coverage_push_openstack_cloud_actions_in_memory_and_pg() -> TestResult {
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let cid = Uuid::new_v4();

        // 1. In-memory fallbacks
        let mem = Arc::new(InMemoryCoreStore::new());
        let (mem_state, headers) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            mem as Arc<dyn CoreStore>,
        )?;
        for act in [
            "inventory-summary",
            "rows",
            "counts",
            "project-summaries",
            "host-impact",
            "blast-radius",
            "needs-attention",
            "usage",
            "other",
        ] {
            let _ = handle_openstack_cloud_action(
                Arc::clone(&mem_state),
                act,
                cid.to_string(),
                headers.clone(),
                HashMap::new(),
                Bytes::new(),
            )
            .await?;
        }
        assert!(handle_openstack_cloud_action(
            Arc::clone(&mem_state),
            "storage-pool-ceph-confirm",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new()
        )
        .await
        .is_err());

        // 2. Real PG: seed rich OpenStack resources
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let sfx = pid.simple().to_string();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'OsCloud', $2, 1)"#)
            .bind(pid).bind(format!("osc-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'MainCloud', $3, 1)"#)
            .bind(cid).bind(pid).bind(format!("mc-{sfx}")).execute(&pool).await?;

        let rows_data = [
            (
                "Project",
                "p-1",
                "Billing",
                "RegionOne",
                Some("az1"),
                None,
                None,
                Some("active"),
                Some("enabled"),
                json!({"domainId": "dom-1"}),
            ),
            (
                "Hypervisor",
                "hv-1",
                "hv-1",
                "RegionOne",
                Some("az1"),
                Some("hv-1"),
                None,
                Some("up"),
                Some("enabled"),
                json!({}),
            ),
            (
                "Instance",
                "i-1",
                "app-1",
                "RegionOne",
                Some("az1"),
                Some("hv-1"),
                Some("p-1"),
                Some("active"),
                Some("enabled"),
                json!({}),
            ),
            (
                "Instance",
                "i-2",
                "app-2",
                "RegionOne",
                Some("az1"),
                Some("hv-1"),
                Some("p-1"),
                Some("error"),
                Some("enabled"),
                json!({}),
            ),
            (
                "Volume",
                "v-1",
                "vol-1",
                "RegionOne",
                Some("az1"),
                None,
                Some("p-1"),
                Some("in-use"),
                Some("enabled"),
                json!({}),
            ),
            (
                "StoragePool",
                "sp-1",
                "ceph-pool",
                "RegionOne",
                Some("az1"),
                None,
                None,
                Some("up"),
                Some("enabled"),
                json!({"poolName": "rbd"}),
            ),
            (
                "Service",
                "svc-1",
                "nova-compute",
                "RegionOne",
                Some("az1"),
                Some("hv-1"),
                None,
                Some("down"),
                Some("enabled"),
                json!({}),
            ),
            (
                "BareMetalNode",
                "bm-1",
                "bm-1",
                "RegionOne",
                Some("az1"),
                None,
                None,
                Some("available"),
                Some("enabled"),
                json!({"resourceClass": "baremetal.large"}),
            ),
            (
                "BareMetalNode",
                "bm-2",
                "bm-2",
                "RegionOne",
                Some("az1"),
                None,
                None,
                Some("active"),
                Some("maintenance"),
                json!({"resourceClass": "baremetal.large"}),
            ),
            (
                "BareMetalNode",
                "bm-3",
                "bm-3",
                "RegionOne",
                Some("az1"),
                None,
                None,
                Some("deploy failed"),
                Some("enabled"),
                json!({"resourceClass": "baremetal.large", "maintenance": true}),
            ),
        ];
        for (kind, ext, nm, reg, az, hyp, osp, st, adm, facts) in rows_data {
            sqlx::query(
                r#"INSERT INTO "OpenStackResource"
                   ("_id", "projectId", "openStackCloudId", "kind", "externalId", "name",
                    "regionName", "availabilityZone", "hypervisorName", "openStackProjectId",
                    "status", "adminState", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                    "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes", "facts",
                    "lastSeenAt", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 32, 16, 1024, 512, 2048, 1024, $13, NOW(), 1)"#,
            )
            .bind(Uuid::new_v4()).bind(pid).bind(cid).bind(kind).bind(ext).bind(nm)
            .bind(reg).bind(az).bind(hyp).bind(osp).bind(st).bind(adm).bind(facts)
            .execute(&pool).await?;
        }

        let pg_store = Arc::new(PgCoreStore::new(pool));
        let (pg_state, _) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            pg_store as Arc<dyn CoreStore>,
        )?;

        let Json(sum) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "inventory-summary",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        assert_eq!(sum["instanceCount"], 2);
        let Json(bmc) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "bare-metal-classes",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        assert_eq!(bmc["classes"].as_array().map(Vec::len), Some(1));
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "bare-metal-failed-nodes",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"resourceClass": 123}).to_string())
        )
        .await
        .is_err());
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "bare-metal-failed-nodes",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"resourceClass": "baremetal.large"}).to_string()),
        )
        .await?;
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "needs-attention",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "region-summaries",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "top-consumers",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "blast-radius",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"kind": "Bogus", "externalId": "x"}).to_string())
        )
        .await
        .is_err());
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "blast-radius",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"kind": "Hypervisor", "externalId": "hv-1"}).to_string()),
        )
        .await?;
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "services",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"search": "a".repeat(260)}).to_string())
        )
        .await
        .is_err());
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "services",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"search": "nova"}).to_string()),
        )
        .await?;
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "rows",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"kind": "Bogus"}).to_string())
        )
        .await
        .is_err());
        let Json(paged) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "rows",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"kind": "Instance", "limit": 1}).to_string()),
        )
        .await?;
        assert!(paged["nextExternalId"].is_string());
        for by in [
            "status",
            "regionName",
            "availabilityZone",
            "adminState",
            "openStackProjectId",
            "hypervisorName",
        ] {
            let _ = handle_openstack_cloud_action(
                Arc::clone(&pg_state),
                "counts",
                cid.to_string(),
                headers.clone(),
                HashMap::new(),
                Bytes::from(json!({"kind": "Instance", "by": by}).to_string()),
            )
            .await?;
        }
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "counts",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"kind": "Instance", "by": "invalid"}).to_string())
        )
        .await
        .is_err());
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "unsupported",
            cid.to_string(),
            headers,
            HashMap::new(),
            Bytes::new()
        )
        .await
        .is_err());

        Ok(())
    }
}
