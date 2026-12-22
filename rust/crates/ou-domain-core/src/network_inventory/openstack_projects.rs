//! OpenStackResourceAPI project, domain, topology, storage-pool, and resource-scoped actions.

use super::*;

pub(super) async fn openstack_cloud_project_summaries(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let wanted_ids: Vec<String> = payload
        .get("projectIds")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let rows = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack project summaries failed: {e}"))
    })?;

    let filter_set: HashSet<String> = wanted_ids.into_iter().collect();
    #[derive(Default)]
    struct ProjSum {
        name: Option<String>,
        instances: i64,
        active_instances: i64,
        volumes: i64,
        networks: i64,
        routers: i64,
        floating_ips: i64,
        attention: i64,
    }
    let mut sums: BTreeMap<String, ProjSum> = BTreeMap::new();
    let mut att_rows: Vec<Value> = Vec::new();
    let mut att_by_kind: BTreeMap<String, i64> = BTreeMap::new();

    for r in &rows {
        let kind: String = r.try_get("kind").unwrap_or_default();
        let ext: String = r.try_get("externalId").unwrap_or_default();
        let os_proj: Option<String> = r.try_get("openStackProjectId").unwrap_or(None);
        let target_pid = if kind == "Project" {
            Some(ext.clone())
        } else {
            os_proj.filter(|s| !s.is_empty())
        };
        let Some(tpid) = target_pid else { continue };
        if !filter_set.is_empty() && !filter_set.contains(&tpid) {
            continue;
        }
        let entry = sums.entry(tpid).or_default();
        let st: Option<String> = r.try_get("status").unwrap_or(None);
        let adm: Option<String> = r.try_get("adminState").unwrap_or(None);
        match kind.as_str() {
            "Project" => {
                entry.name = r.try_get("name").unwrap_or(None);
            }
            "Instance" => {
                entry.instances += 1;
                if st
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("active"))
                {
                    entry.active_instances += 1;
                }
            }
            "Volume" => entry.volumes += 1,
            "Network" => entry.networks += 1,
            "Router" => entry.routers += 1,
            "FloatingIp" => entry.floating_ips += 1,
            _ => {}
        }
        if openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind) {
            entry.attention += 1;
            *att_by_kind.entry(kind).or_insert(0) += 1;
            if att_rows.len() < 100 {
                att_rows.push(openstack_resource_row_json(r));
            }
        }
    }
    let summaries: Vec<Value> = sums
        .into_iter()
        .map(|(pid, s)| {
            json!({
                "projectId": pid,
                "projectName": s.name.unwrap_or_else(|| pid.clone()),
                "instanceCount": s.instances,
                "activeInstanceCount": s.active_instances,
                "volumeCount": s.volumes,
                "networkCount": s.networks,
                "routerCount": s.routers,
                "floatingIpCount": s.floating_ips,
                "attentionCount": s.attention,
            })
        })
        .collect();
    Ok(Json(json!({
        "summaries": summaries,
        "attention": { "rows": att_rows, "totalsByKind": att_by_kind, "leftOut": [] },
    })))
}

pub(super) async fn openstack_cloud_project_overview(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let os_proj = body_opt_str(payload, "projectId")
        .ok_or_else(|| DomainError::BadData("projectId is required.".to_string()))?;
    let rows = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "deletedAt" IS NULL
             AND ("openStackProjectId" = $2 OR ("kind" = 'Project' AND "externalId" = $2))"#,
    )
    .bind(cid)
    .bind(os_proj)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack project overview failed: {e}"))
    })?;

    let mut proj_name = os_proj.to_string();
    let mut instances = 0i64;
    let mut active = 0i64;
    let mut volumes = 0i64;
    let mut networks = 0i64;
    let mut routers = 0i64;
    let mut fips = 0i64;
    let mut att_rows: Vec<Value> = Vec::new();
    let mut att_by_kind: BTreeMap<String, i64> = BTreeMap::new();
    let mut hyps_used: HashMap<String, i64> = HashMap::new();

    for r in &rows {
        let kind: String = r.try_get("kind").unwrap_or_default();
        let st: Option<String> = r.try_get("status").unwrap_or(None);
        let adm: Option<String> = r.try_get("adminState").unwrap_or(None);
        match kind.as_str() {
            "Project" => {
                if let Some(n) = r
                    .try_get::<Option<String>, _>("name")
                    .unwrap_or(None)
                    .filter(|s| !s.is_empty())
                {
                    proj_name = n;
                }
            }
            "Instance" => {
                instances += 1;
                if st
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case("active"))
                {
                    active += 1;
                }
                if let Some(h) = r
                    .try_get::<Option<String>, _>("hypervisorName")
                    .unwrap_or(None)
                    .filter(|s| !s.is_empty())
                {
                    *hyps_used.entry(h).or_insert(0) += 1;
                }
            }
            "Volume" => volumes += 1,
            "Network" => networks += 1,
            "Router" => routers += 1,
            "FloatingIp" => fips += 1,
            _ => {}
        }
        if openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind) {
            *att_by_kind.entry(kind).or_insert(0) += 1;
            att_rows.push(openstack_resource_row_json(r));
        }
    }
    let hyp_names: Vec<String> = hyps_used.keys().cloned().collect();
    let hosts_down: Vec<Value> = if hyp_names.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"SELECT "externalId", "name", "regionName"
               FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1
                 AND "kind" = 'Hypervisor'
                 AND "deletedAt" IS NULL
                 AND LOWER(COALESCE("status", '')) IN ('down', 'error')
                 AND ("name" = ANY($2) OR "externalId" = ANY($2))"#,
        )
        .bind(cid)
        .bind(&hyp_names)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|h| {
            let hname: String = h
                .try_get::<Option<String>, _>("name")
                .unwrap_or(None)
                .unwrap_or_default();
            let ext: String = h.try_get("externalId").unwrap_or_default();
            let reg: Option<String> = h.try_get("regionName").unwrap_or(None);
            let cnt = hyps_used
                .get(&hname)
                .or_else(|| hyps_used.get(&ext))
                .copied()
                .unwrap_or(0);
            json!({
                "hypervisorName": hname,
                "regionName": reg,
                "externalId": ext,
                "instanceCount": cnt,
            })
        })
        .collect()
    };

    Ok(Json(json!({
        "summary": {
            "projectId": os_proj,
            "projectName": proj_name,
            "instanceCount": instances,
            "activeInstanceCount": active,
            "volumeCount": volumes,
            "networkCount": networks,
            "routerCount": routers,
            "floatingIpCount": fips,
        },
        "attention": { "rows": att_rows, "totalsByKind": att_by_kind, "leftOut": [] },
        "hostsDown": hosts_down,
        "labels": [],
    })))
}

pub(super) async fn openstack_cloud_domain_summaries(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let rows = sqlx::query(
        r#"SELECT COALESCE(NULLIF(TRIM("facts"->>'domainId'), ''), 'default') AS "dom",
                  "status", "adminState"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = 'Project' AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack domain summaries failed: {e}"))
    })?;

    let mut by_dom: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for r in rows {
        let dom: String = r.try_get("dom").unwrap_or_else(|_| "default".to_string());
        let adm: String = r
            .try_get::<Option<String>, _>("adminState")
            .unwrap_or(None)
            .unwrap_or_default();
        let e = by_dom.entry(dom).or_insert((0, 0));
        e.0 += 1;
        if !adm.eq_ignore_ascii_case("disabled") {
            e.1 += 1;
        }
    }
    let summaries: Vec<Value> = by_dom
        .into_iter()
        .map(|(dom, (tot, en))| {
            json!({
                "domainId": dom,
                "projectCount": tot,
                "enabledProjectCount": en,
            })
        })
        .collect();
    Ok(Json(json!({ "summaries": summaries })))
}

pub(super) async fn openstack_cloud_domain_projects(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let domain_id = body_opt_str(payload, "domainId")
        .ok_or_else(|| DomainError::BadData("domainId is required.".to_string()))?;
    let project_ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT "externalId" FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "kind" = 'Project'
             AND "deletedAt" IS NULL
             AND COALESCE(NULLIF(TRIM("facts"->>'domainId'), ''), 'default') = $2
           ORDER BY "externalId" ASC"#,
    )
    .bind(cid)
    .bind(domain_id)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack domain projects failed: {e}"))
    })?;
    Ok(Json(json!({ "projectIds": project_ids })))
}

pub(super) async fn openstack_cloud_topology(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let region_filter = ctx.region_filter;
    let rows = sqlx::query(
        r#"SELECT "_id", "kind", "externalId", "name", "regionName", "availabilityZone",
                  "hypervisorName", "openStackProjectId", "status", "adminState",
                  "disabledReason", "vcpuCapacity", "vcpuAllocated", "memoryCapacityBytes",
                  "memoryAllocatedBytes", "diskCapacityBytes", "diskAllocatedBytes",
                  "instanceCount", "facts", "lastSeenAt"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "deletedAt" IS NULL
             AND "kind" IN ('Region', 'AvailabilityZone', 'Hypervisor', 'Network', 'Router', 'StoragePool', 'Service', 'Instance')
             AND ($2::text IS NULL OR "regionName" = $2)
           ORDER BY "kind" ASC, "externalId" ASC
           LIMIT 2000"#,
    )
    .bind(cid)
    .bind(region_filter)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("OpenStack topology query failed: {e}")))?;

    let mut regions = Vec::new();
    let mut zones = Vec::new();
    let mut hypervisors = Vec::new();
    let mut networks = Vec::new();
    let mut routers = Vec::new();
    let mut storage_pools = Vec::new();
    let mut services = Vec::new();
    let mut instances = Vec::new();
    for r in &rows {
        let kind: String = r.try_get("kind").unwrap_or_default();
        let item = openstack_resource_row_json(r);
        match kind.as_str() {
            "Region" => regions.push(item),
            "AvailabilityZone" => zones.push(item),
            "Hypervisor" => hypervisors.push(item),
            "Network" => networks.push(item),
            "Router" => routers.push(item),
            "StoragePool" => storage_pools.push(item),
            "Service" => services.push(item),
            "Instance" => instances.push(item),
            _ => {}
        }
    }
    Ok(Json(json!({
        "regions": regions,
        "zones": zones,
        "hypervisors": hypervisors,
        "networks": networks,
        "routers": routers,
        "storagePools": storage_pools,
        "services": services,
        "instances": instances,
        "truncated": rows.len() >= 2000,
    })))
}

pub(super) async fn openstack_cloud_reach_of_instance(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let props = ctx.props;
    let payload = ctx.payload;
    let instance_id = body_opt_str(payload, "instanceId")
        .ok_or_else(|| DomainError::BadData("instanceId is required.".to_string()))?;
    let inst_name: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = 'Instance'
             AND "externalId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cid)
    .bind(instance_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();

    let mut hosts: Vec<Value> = Vec::new();
    if check_dynamic_model_permission("Host", props, DatabaseRequestType::Read).is_ok() {
        if let Some(ref name) = inst_name {
            let hrows: Vec<(Uuid, String, String)> = sqlx::query_as(
                r#"SELECT "_id", "name", "hostIdentifier" FROM "Host"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND (LOWER("name") = LOWER($2) OR LOWER("hostIdentifier") = LOWER($2) OR LOWER("hostIdentifier") = LOWER($3))
                   LIMIT 20"#,
            )
            .bind(pid)
            .bind(name)
            .bind(instance_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            for (hid, hname, hident) in hrows {
                hosts.push(
                    json!({ "_id": hid.to_string(), "name": hname, "hostIdentifier": hident }),
                );
            }
        }
    }
    Ok(Json(json!({
        "hostCount": hosts.len(),
        "hosts": hosts,
        "kubernetesNodeCount": 0,
        "kubernetesNodes": [],
        "kubernetesClusters": [],
        "serviceCount": 0,
        "services": [],
    })))
}

pub(super) async fn openstack_cloud_host_of_machine(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let props = ctx.props;
    let payload = ctx.payload;
    let machine = body_opt_str(payload, "machineName")
        .ok_or_else(|| DomainError::BadData("machineName is required.".to_string()))?;
    let host = if check_dynamic_model_permission("Host", props, DatabaseRequestType::Read).is_ok() {
        sqlx::query_as::<_, (Uuid, String, String)>(
            r#"SELECT "_id", "name", "hostIdentifier" FROM "Host"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (LOWER("name") = LOWER($2) OR LOWER("hostIdentifier") = LOWER($2))
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(machine)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .map(|(id, name, ident)| json!({ "_id": id.to_string(), "name": name, "hostIdentifier": ident }))
    } else {
        None
    };
    Ok(Json(json!({ "host": host })))
}

pub(super) async fn openstack_cloud_kubernetes_cluster_of_magnum_cluster(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let props = ctx.props;
    let payload = ctx.payload;
    let ext_id = body_opt_str(payload, "externalId")
        .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
    let magnum_name: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = 'ContainerCluster'
             AND "externalId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cid)
    .bind(ext_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();
    let link =
        if check_dynamic_model_permission("KubernetesCluster", props, DatabaseRequestType::Read)
            .is_ok()
        {
            if let Some(ref mname) = magnum_name {
                sqlx::query_as::<_, (Uuid, String, String)>(
                    r#"SELECT "_id", "name", "clusterIdentifier" FROM "KubernetesCluster"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
                     AND (LOWER("name") = LOWER($2) OR LOWER("clusterIdentifier") = LOWER($2))
                   LIMIT 1"#,
                )
                .bind(pid)
                .bind(mname)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .map(|(id, name, ident)| {
                    json!({
                        "kubernetesClusterId": id.to_string(),
                        "name": name,
                        "clusterIdentifier": ident,
                    })
                })
            } else {
                None
            }
        } else {
            None
        };
    Ok(Json(json!({ "link": link })))
}

pub(super) async fn openstack_cloud_storage_pool_ceph(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let props = ctx.props;
    let payload = ctx.payload;
    let ext_id = body_opt_str(payload, "externalId")
        .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
    let pool_row = sqlx::query(
        r#"SELECT "facts" FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = 'StoragePool'
             AND "externalId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cid)
    .bind(ext_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not read storage pool: {e}")))?
    .ok_or_else(|| DomainError::NotFound("OpenStack storage pool not found.".to_string()))?;

    let facts: Value = pool_row
        .try_get::<Option<Value>, _>("facts")
        .unwrap_or(None)
        .unwrap_or_else(|| json!({}));

    let can_read_ceph =
        check_dynamic_model_permission("CephCluster", props, DatabaseRequestType::Read).is_ok();
    let ceph_clusters: Vec<(Uuid, String, Option<i32>, Option<f64>)> = if can_read_ceph {
        sqlx::query_as(
            r#"SELECT "_id", "name", "healthStatus", "capacityUsedPercent"::double precision
               FROM "CephCluster"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };

    let linked_cluster_id = facts
        .get("cephClusterId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let is_not_ceph = facts.get("isNotCeph") == Some(&Value::Bool(true));
    let ceph_pool_name = facts
        .get("cephPoolName")
        .or_else(|| facts.get("poolName"))
        .and_then(Value::as_str);

    let linked_row =
        linked_cluster_id.and_then(|lid| ceph_clusters.iter().find(|(id, _, _, _)| *id == lid));
    let state_str = if is_not_ceph {
        "not-ceph"
    } else if linked_row.is_some() {
        "linked"
    } else {
        "unlinked"
    };
    Ok(Json(json!({
        "link": {
            "state": state_str,
            "clusterId": linked_row.map(|(id, _, _, _)| id.to_string()),
            "clusterName": linked_row.map(|(_, n, _, _)| n.clone()),
            "cephPoolName": ceph_pool_name,
        },
        "clusters": ceph_clusters.iter().map(|(id, n, _, _)| json!({ "id": id.to_string(), "name": n })).collect::<Vec<_>>(),
        "health": linked_row.and_then(|(_, _, h, _)| *h),
        "capacityUsedPercent": linked_row.and_then(|(_, _, _, c)| *c),
    })))
}

pub(super) async fn openstack_cloud_storage_pool_ceph_confirm(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let ext_id = body_opt_str(payload, "externalId")
        .ok_or_else(|| DomainError::BadData("externalId is required.".to_string()))?;
    let existing = sqlx::query(
        r#"SELECT "_id", "facts" FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = 'StoragePool'
             AND "externalId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cid)
    .bind(ext_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not read storage pool: {e}")))?
    .ok_or_else(|| DomainError::NotFound("OpenStack storage pool not found.".to_string()))?;

    let row_id: Uuid = existing
        .try_get("_id")
        .map_err(|_| DomainError::ServiceUnavailable("Storage pool missing _id.".to_string()))?;
    let mut facts: Map<String, Value> = existing
        .try_get::<Option<Value>, _>("facts")
        .unwrap_or(None)
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    if payload.get("forget") == Some(&Value::Bool(true)) {
        facts.remove("cephClusterId");
        facts.remove("isNotCeph");
    } else if payload.get("isNotCeph") == Some(&Value::Bool(true)) {
        facts.remove("cephClusterId");
        facts.insert("isNotCeph".to_string(), json!(true));
    } else if let Some(ceph_raw) = body_opt_str(payload, "cephClusterId") {
        let ceph_id = Uuid::parse_str(ceph_raw)
            .map_err(|_| DomainError::BadData("Invalid cephClusterId.".to_string()))?;
        let exists: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "CephCluster"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(ceph_id)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .unwrap_or(None);
        if exists.is_none() {
            return Err(DomainError::NotFound("Ceph cluster not found.".to_string()));
        }
        facts.remove("isNotCeph");
        facts.insert("cephClusterId".to_string(), json!(ceph_id.to_string()));
    } else {
        return Err(DomainError::BadData(
            "Specify cephClusterId, isNotCeph, or forget.".to_string(),
        ));
    }

    sqlx::query(
        r#"UPDATE "OpenStackResource"
           SET "facts" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(row_id)
    .bind(Value::Object(facts))
    .execute(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not update storage pool: {e}")))?;

    Ok(Json(json!({})))
}

pub(super) async fn handle_openstack_resource_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    resource_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid_str = parse_uuid(&resource_id, "Invalid resourceId.")?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;

    let Some(pool) = state.store.pg_pool() else {
        let model = match action {
            "placement-of-host" => "Host",
            "placement-of-kubernetes-cluster" => "KubernetesCluster",
            "placement-of-docker-host" => "DockerHost",
            "placement-of-database-server" => "DatabaseServer",
            _ => "OpenStackCloud",
        };
        check_dynamic_model_permission(model, &props, DatabaseRequestType::Read)?;
        return Ok(Json(json!({ "placement": null, "placements": [] })));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let rid = Uuid::parse_str(&rid_str)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;

    match action {
        "placement-of-host" => {
            check_dynamic_model_permission("Host", &props, DatabaseRequestType::Read)?;
            let host: Option<(String, String)> = sqlx::query_as(
                r#"SELECT "name", "hostIdentifier" FROM "Host"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
            let placement = if let Some((hname, hident)) = host {
                sqlx::query(
                    r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."kind",
                              r."externalId", r."name", r."regionName", r."availabilityZone",
                              r."hypervisorName", r."openStackProjectId"
                       FROM "OpenStackResource" r
                       INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" IN ('Instance', 'Hypervisor')
                         AND (LOWER(COALESCE(r."name", '')) IN (LOWER($2), LOWER($3))
                              OR LOWER(r."externalId") = LOWER($3))
                       LIMIT 1"#,
                )
                .bind(pid)
                .bind(&hname)
                .bind(&hident)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .map(|r| {
                    json!({
                        "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                        "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                        "kind": r.try_get::<String, _>("kind").unwrap_or_default(),
                        "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                        "regionName": r.try_get::<Option<String>, _>("regionName").unwrap_or(None),
                        "availabilityZone": r.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
                        "hypervisorName": r.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
                        "openStackProjectId": r.try_get::<Option<String>, _>("openStackProjectId").unwrap_or(None),
                    })
                })
            } else {
                None
            };
            Ok(Json(json!({ "placement": placement })))
        }
        "placement-of-service" => {
            check_dynamic_model_permission("Service", &props, DatabaseRequestType::Read)?;
            let svc_exists: Option<String> = sqlx::query_scalar(
                r#"SELECT "name" FROM "Service"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
            let placements: Vec<Value> = if let Some(sname) = svc_exists {
                sqlx::query(
                    r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."externalId",
                              r."name", r."regionName", r."availabilityZone", r."hypervisorName"
                       FROM "OpenStackResource" r
                       INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" = 'Instance'
                         AND LOWER(COALESCE(r."name", '')) LIKE LOWER($2)
                       LIMIT 50"#,
                )
                .bind(pid)
                .bind(format!("%{sname}%"))
                .fetch_all(pool)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|r| {
                    json!({
                        "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                        "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                        "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                        "regionName": r.try_get::<Option<String>, _>("regionName").unwrap_or(None),
                        "availabilityZone": r.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
                        "hypervisorName": r.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
                    })
                })
                .collect()
            } else {
                Vec::new()
            };
            Ok(Json(json!({ "placements": placements })))
        }
        "placement-of-kubernetes-node" => {
            check_dynamic_model_permission("KubernetesCluster", &props, DatabaseRequestType::Read)?;
            let node_name = body_opt_str(&payload, "nodeName")
                .ok_or_else(|| DomainError::BadData("nodeName is required.".to_string()))?;
            let placement = sqlx::query(
                r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."externalId",
                          r."name", r."regionName", r."availabilityZone", r."hypervisorName",
                          r."openStackProjectId"
                   FROM "OpenStackResource" r
                   INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                   WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                     AND r."kind" = 'Instance'
                     AND (LOWER(COALESCE(r."name", '')) = LOWER($2) OR LOWER(r."externalId") = LOWER($2))
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(node_name)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .map(|r| {
                json!({
                    "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                    "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                    "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                    "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                    "regionName": r.try_get::<Option<String>, _>("regionName").unwrap_or(None),
                    "availabilityZone": r.try_get::<Option<String>, _>("availabilityZone").unwrap_or(None),
                    "hypervisorName": r.try_get::<Option<String>, _>("hypervisorName").unwrap_or(None),
                    "openStackProjectId": r.try_get::<Option<String>, _>("openStackProjectId").unwrap_or(None),
                })
            });
            Ok(Json(json!({ "placement": placement })))
        }
        "magnum-cluster-of-kubernetes-cluster" => {
            check_dynamic_model_permission("KubernetesCluster", &props, DatabaseRequestType::Read)?;
            let k8s: Option<(String, String)> = sqlx::query_as(
                r#"SELECT "name", "clusterIdentifier" FROM "KubernetesCluster"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .unwrap_or(None);
            let link = if let Some((kname, kident)) = k8s {
                sqlx::query(
                    r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."externalId", r."name"
                       FROM "OpenStackResource" r
                       INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                       WHERE r."projectId" = $1 AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" = 'ContainerCluster'
                         AND LOWER(COALESCE(r."name", '')) IN (LOWER($2), LOWER($3))
                       LIMIT 1"#,
                )
                .bind(pid)
                .bind(&kname)
                .bind(&kident)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .map(|r| {
                    json!({
                        "cloudId": r.try_get::<Uuid, _>("openStackCloudId").map(|u| u.to_string()).unwrap_or_default(),
                        "cloudName": r.try_get::<String, _>("cloudName").unwrap_or_default(),
                        "externalId": r.try_get::<String, _>("externalId").unwrap_or_default(),
                        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
                    })
                })
            } else {
                None
            };
            Ok(Json(json!({ "link": link })))
        }
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack resource action \"{other}\"."
        ))),
    }
}
