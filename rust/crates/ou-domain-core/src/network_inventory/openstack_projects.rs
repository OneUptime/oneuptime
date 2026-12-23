//! OpenStackResourceAPI project, domain, topology, storage-pool, and resource-scoped actions.

use super::*;
use crate::openstack_across_products::get_reach_of_instance;
use chrono::Utc;
use ou_openstack::links::ReachAcrossProducts;

/// Maximum instance label pairs returned by `project-overview` (`OPENSTACK_PROJECT_LABEL_LIMIT`).
const OPENSTACK_PROJECT_LABEL_LIMIT: i64 = 50;

/// Maximum attention rows per kind returned by `project-summaries` (`OpenStackResourceAPI.ts:1168`).
const OPENSTACK_PROJECT_SUMMARY_ATTENTION_ROWS_PER_KIND: usize = 500;

/// Maximum attention rows per kind returned by `project-overview`
/// (`OPENSTACK_PROJECT_ATTENTION_ROWS_PER_KIND` in `OpenStackResourceService.ts`).
const OPENSTACK_PROJECT_ATTENTION_ROWS_PER_KIND: usize = 200;

fn parse_uuid_list<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<Uuid> {
    ids.filter_map(|id| Uuid::parse_str(id).ok()).collect()
}

/// Port of Node `OpenStackResourceAPI.keepReachCallerMayRead`: narrows `hosts`, `services`,
/// `kubernetesClusters`, and `kubernetesNodes` to rows the caller may read in their respective
/// products, recomputing counts with Node's exact formulas.
async fn keep_reach_caller_may_read(
    state: &CoreDomainState,
    project_id: &str,
    props: &InteractionProps,
    reach: ReachAcrossProducts,
) -> Result<ReachAcrossProducts, DomainError> {
    let host_ids = parse_uuid_list(reach.hosts.iter().map(|h| h.id.as_str()));
    let service_ids = parse_uuid_list(reach.services.iter().map(|s| s.id.as_str()));
    let cluster_ids = parse_uuid_list(reach.kubernetes_clusters.iter().map(|c| c.id.as_str()));

    let visible_hosts =
        rbac::filter_visible_ids_if_permitted(state, "Host", project_id, props, &host_ids).await?;
    let visible_services =
        rbac::filter_visible_ids_if_permitted(state, "Service", project_id, props, &service_ids)
            .await?;
    let visible_clusters = rbac::filter_visible_ids_if_permitted(
        state,
        "KubernetesCluster",
        project_id,
        props,
        &cluster_ids,
    )
    .await?;

    let orig_hosts_len = reach.hosts.len();
    let orig_services_len = reach.services.len();

    let kept_hosts: Vec<_> = reach
        .hosts
        .into_iter()
        .filter(|h| {
            Uuid::parse_str(&h.id)
                .ok()
                .is_some_and(|id| visible_hosts.contains(&id))
        })
        .collect();
    let kept_services: Vec<_> = reach
        .services
        .into_iter()
        .filter(|s| {
            Uuid::parse_str(&s.id)
                .ok()
                .is_some_and(|id| visible_services.contains(&id))
        })
        .collect();
    let kept_nodes: Vec<_> = reach
        .kubernetes_nodes
        .into_iter()
        .filter(|n| {
            Uuid::parse_str(&n.cluster_id)
                .ok()
                .is_some_and(|id| visible_clusters.contains(&id))
        })
        .collect();
    let kept_clusters: Vec<_> = reach
        .kubernetes_clusters
        .into_iter()
        .filter(|c| {
            Uuid::parse_str(&c.id)
                .ok()
                .is_some_and(|id| visible_clusters.contains(&id))
        })
        .collect();

    let host_count = reach
        .host_count
        .saturating_sub(orig_hosts_len.saturating_sub(kept_hosts.len()));
    let kubernetes_node_count: usize = kept_clusters.iter().map(|c| c.node_count).sum();
    let service_count = reach
        .service_count
        .saturating_sub(orig_services_len.saturating_sub(kept_services.len()));

    Ok(ReachAcrossProducts {
        instance_count: reach.instance_count,
        instances: reach.instances,
        host_count,
        hosts: kept_hosts,
        kubernetes_node_count,
        kubernetes_nodes: kept_nodes,
        kubernetes_clusters: kept_clusters,
        service_count,
        services: kept_services,
    })
}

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
    let mut att_kept_by_kind: HashMap<String, usize> = HashMap::new();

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
        if !matches!(kind.as_str(), "Hypervisor" | "Service" | "Api")
            && openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind)
        {
            entry.attention += 1;
            *att_by_kind.entry(kind.clone()).or_insert(0) += 1;
            let kept = att_kept_by_kind.entry(kind).or_insert(0);
            if *kept < OPENSTACK_PROJECT_SUMMARY_ATTENTION_ROWS_PER_KIND {
                *kept += 1;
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
    let mut att_kept_by_kind: HashMap<String, usize> = HashMap::new();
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
        if !matches!(kind.as_str(), "Hypervisor" | "Service" | "Api")
            && openstack_row_needs_attention(st.as_deref(), adm.as_deref(), &kind)
        {
            *att_by_kind.entry(kind.clone()).or_insert(0) += 1;
            let kept = att_kept_by_kind.entry(kind).or_insert(0);
            if *kept < OPENSTACK_PROJECT_ATTENTION_ROWS_PER_KIND {
                *kept += 1;
                att_rows.push(openstack_resource_row_json(r));
            }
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

    let label_rows: Vec<(String, String, i64)> = sqlx::query_as(
        r#"SELECT label.key AS "key", label.value AS "value",
                  COUNT(*)::bigint AS "instanceCount"
           FROM "OpenStackResource",
                jsonb_each_text(
                  CASE WHEN jsonb_typeof("facts"->'labels') = 'object'
                    THEN "facts"->'labels' ELSE '{}'::jsonb END
                ) AS label
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Instance'
             AND "openStackProjectId" = $3 AND "deletedAt" IS NULL
           GROUP BY label.key, label.value
           ORDER BY COUNT(*) DESC, label.key ASC, label.value ASC
           LIMIT $4"#,
    )
    .bind(ctx.pid)
    .bind(cid)
    .bind(os_proj)
    .bind(OPENSTACK_PROJECT_LABEL_LIMIT)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("OpenStack project labels query failed: {e}"))
    })?;
    let labels: Vec<Value> = label_rows
        .into_iter()
        .map(|(key, value, instance_count)| {
            json!({
                "key": key,
                "value": value,
                "instanceCount": instance_count,
            })
        })
        .collect();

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
        "labels": labels,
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

    let reach = get_reach_of_instance(pool, pid, cid, instance_id, Utc::now())
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "OpenStack reach-of-instance query failed: {e}"
            ))
        })?;
    let filtered = keep_reach_caller_may_read(ctx.state, ctx.project_id, props, reach).await?;
    let value = serde_json::to_value(&filtered).map_err(|e| {
        DomainError::Internal(format!("Could not serialize OpenStack instance reach: {e}"))
    })?;
    Ok(Json(value))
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
    let visible_hosts =
        rbac::visible_ids_if_permitted(ctx.state, "Host", ctx.project_id, props, None, 20_000)
            .await?
            .unwrap_or_default();
    let host = if !visible_hosts.is_empty() {
        let allowed_hosts: Vec<Uuid> = visible_hosts.into_iter().collect();
        sqlx::query_as::<_, (Uuid, String, String)>(
            r#"SELECT "_id", "name", "hostIdentifier" FROM "Host"
               WHERE "projectId" = $1 AND "_id" = ANY($3) AND "deletedAt" IS NULL
                 AND (LOWER("name") = LOWER($2) OR LOWER("hostIdentifier") = LOWER($2))
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(machine)
        .bind(&allowed_hosts)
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
    let visible_clusters = rbac::visible_ids_if_permitted(
        ctx.state,
        "KubernetesCluster",
        ctx.project_id,
        props,
        None,
        20_000,
    )
    .await?
    .unwrap_or_default();
    let link = if !visible_clusters.is_empty() {
        let allowed_clusters: Vec<Uuid> = visible_clusters.into_iter().collect();
        if let Some(ref mname) = magnum_name {
            sqlx::query_as::<_, (Uuid, String, String)>(
                r#"SELECT "_id", "name", "clusterIdentifier" FROM "KubernetesCluster"
                   WHERE "projectId" = $1 AND "_id" = ANY($3) AND "deletedAt" IS NULL
                     AND (LOWER("name") = LOWER($2) OR LOWER("clusterIdentifier") = LOWER($2))
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(mname)
            .bind(&allowed_clusters)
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

    let visible_ceph = rbac::visible_ids_if_permitted(
        ctx.state,
        "CephCluster",
        ctx.project_id,
        props,
        None,
        5_000,
    )
    .await?
    .unwrap_or_default();
    let ceph_clusters: Vec<(Uuid, String, Option<i32>, Option<f64>)> = if !visible_ceph.is_empty() {
        let allowed_ceph: Vec<Uuid> = visible_ceph.into_iter().collect();
        sqlx::query_as(
            r#"SELECT "_id", "name", "healthStatus", "capacityUsedPercent"::double precision
               FROM "CephCluster"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "name" ASC"#,
        )
        .bind(pid)
        .bind(&allowed_ceph)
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
        rbac::assert_caller_may_read_row(
            ctx.state,
            "CephCluster",
            &ceph_id.to_string(),
            ctx.project_id,
            ctx.props,
            "Ceph cluster not found.",
        )
        .await?;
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

    let visible_clouds =
        rbac::visible_ids_if_permitted(&state, "OpenStackCloud", &project_id, &props, None, 5_000)
            .await?
            .unwrap_or_default();
    let allowed_clouds: Vec<Uuid> = visible_clouds.into_iter().collect();

    match action {
        "placement-of-host" => {
            if !rbac::caller_can_read_row(&state, "Host", &rid_str, &project_id, &props).await?
                || allowed_clouds.is_empty()
            {
                return Ok(Json(json!({ "placement": null })));
            }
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
                       WHERE r."projectId" = $1 AND r."openStackCloudId" = ANY($4)
                         AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" IN ('Instance', 'Hypervisor')
                         AND (LOWER(COALESCE(r."name", '')) IN (LOWER($2), LOWER($3))
                              OR LOWER(r."externalId") = LOWER($3))
                       LIMIT 1"#,
                )
                .bind(pid)
                .bind(&hname)
                .bind(&hident)
                .bind(&allowed_clouds)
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
            if !rbac::caller_can_read_row(&state, "Service", &rid_str, &project_id, &props).await?
                || allowed_clouds.is_empty()
            {
                return Ok(Json(json!({ "placements": [] })));
            }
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
                       WHERE r."projectId" = $1 AND r."openStackCloudId" = ANY($3)
                         AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" = 'Instance'
                         AND LOWER(COALESCE(r."name", '')) LIKE LOWER($2)
                       LIMIT 50"#,
                )
                .bind(pid)
                .bind(format!("%{sname}%"))
                .bind(&allowed_clouds)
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
            if !rbac::caller_can_read_row(
                &state,
                "KubernetesCluster",
                &rid_str,
                &project_id,
                &props,
            )
            .await?
            {
                return Ok(Json(json!({ "placement": null })));
            }
            let node_name = body_opt_str(&payload, "nodeName")
                .ok_or_else(|| DomainError::BadData("nodeName is required.".to_string()))?;
            if allowed_clouds.is_empty() {
                return Ok(Json(json!({ "placement": null })));
            }
            let placement = sqlx::query(
                r#"SELECT r."openStackCloudId", c."name" AS "cloudName", r."externalId",
                          r."name", r."regionName", r."availabilityZone", r."hypervisorName",
                          r."openStackProjectId"
                   FROM "OpenStackResource" r
                   INNER JOIN "OpenStackCloud" c ON c."_id" = r."openStackCloudId"
                   WHERE r."projectId" = $1 AND r."openStackCloudId" = ANY($3)
                     AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                     AND r."kind" = 'Instance'
                     AND (LOWER(COALESCE(r."name", '')) = LOWER($2) OR LOWER(r."externalId") = LOWER($2))
                   LIMIT 1"#,
            )
            .bind(pid)
            .bind(node_name)
            .bind(&allowed_clouds)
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
            if !rbac::caller_can_read_row(
                &state,
                "KubernetesCluster",
                &rid_str,
                &project_id,
                &props,
            )
            .await?
                || allowed_clouds.is_empty()
            {
                return Ok(Json(json!({ "link": null })));
            }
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
                       WHERE r."projectId" = $1 AND r."openStackCloudId" = ANY($4)
                         AND r."deletedAt" IS NULL AND c."deletedAt" IS NULL
                         AND r."kind" = 'ContainerCluster'
                         AND LOWER(COALESCE(r."name", '')) IN (LOWER($2), LOWER($3))
                       LIMIT 1"#,
                )
                .bind(pid)
                .bind(&kname)
                .bind(&kident)
                .bind(&allowed_clouds)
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
        let resolver = Arc::new(InMemoryAuthResolver::new("os-proj-key"));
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
            session_id: Some("sess-osp".to_string()),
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
    async fn coverage_push_openstack_projects_and_resource_actions_pg() -> TestResult {
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        let host_id = Uuid::new_v4();
        let svc_id = Uuid::new_v4();
        let k8s_id = Uuid::new_v4();
        let ceph_id = Uuid::new_v4();

        // In-memory handle_openstack_resource_action paths
        let mem = Arc::new(InMemoryCoreStore::new());
        let (mem_state, headers) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            mem as Arc<dyn CoreStore>,
        )?;
        for act in [
            "placement-of-host",
            "placement-of-kubernetes-cluster",
            "placement-of-docker-host",
            "placement-of-database-server",
            "other",
        ] {
            let _ = handle_openstack_resource_action(
                Arc::clone(&mem_state),
                act,
                host_id.to_string(),
                headers.clone(),
                HashMap::new(),
                Bytes::new(),
            )
            .await?;
        }

        // Real PG
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let sfx = pid.simple().to_string();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'OsProj', $2, 1)"#)
            .bind(pid).bind(format!("osp-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'MainCloud', $3, 1)"#)
            .bind(cid).bind(pid).bind(format!("mc-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "hostId", "openStackCloudId", "version") VALUES ($1, $2, 'web-01', $3, 'inst-1', 'inst-1', $4, 1)"#)
            .bind(host_id).bind(pid).bind(format!("h-{sfx}")).bind(cid).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'web', $3, 1)"#)
            .bind(svc_id).bind(pid).bind(format!("s-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug", "clusterIdentifier", "version") VALUES ($1, $2, 'mag-k8s', $3, 'mag-k8s', 1)"#)
            .bind(k8s_id).bind(pid).bind(format!("k-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "CephCluster" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Ceph1', $3, 1)"#)
            .bind(ceph_id).bind(pid).bind(format!("cp-{sfx}")).execute(&pool).await?;

        for (kind, ext, nm, hyp, osp, st, adm, facts) in [
            (
                "Region",
                "RegionOne",
                "RegionOne",
                None,
                None,
                Some("up"),
                None,
                json!({}),
            ),
            (
                "AvailabilityZone",
                "az1",
                "az1",
                None,
                None,
                Some("up"),
                None,
                json!({}),
            ),
            (
                "Project",
                "os-p1",
                "Payments",
                None,
                None,
                Some("active"),
                Some("enabled"),
                json!({"domainId": "dom-a"}),
            ),
            (
                "Hypervisor",
                "hv-down",
                "hv-down",
                Some("hv-down"),
                None,
                Some("down"),
                Some("enabled"),
                json!({}),
            ),
            (
                "Instance",
                "inst-1",
                "web-01",
                Some("hv-down"),
                Some("os-p1"),
                Some("active"),
                None,
                json!({}),
            ),
            (
                "Volume",
                "vol-1",
                "v1",
                None,
                Some("os-p1"),
                Some("error"),
                None,
                json!({}),
            ),
            (
                "Network",
                "net-1",
                "n1",
                None,
                Some("os-p1"),
                Some("active"),
                None,
                json!({}),
            ),
            (
                "Router",
                "rtr-1",
                "r1",
                None,
                Some("os-p1"),
                Some("active"),
                None,
                json!({}),
            ),
            (
                "FloatingIp",
                "fip-1",
                "1.2.3.4",
                None,
                Some("os-p1"),
                Some("active"),
                None,
                json!({}),
            ),
            (
                "ContainerCluster",
                "mag-1",
                "mag-k8s",
                None,
                Some("os-p1"),
                Some("active"),
                None,
                json!({}),
            ),
            (
                "StoragePool",
                "pool-1",
                "rbd-pool",
                None,
                None,
                Some("up"),
                None,
                json!({"cephPoolName": "rbd"}),
            ),
            (
                "Service",
                "svc-nova",
                "nova",
                None,
                None,
                Some("up"),
                None,
                json!({}),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "OpenStackResource"
                   ("_id", "projectId", "openStackCloudId", "kind", "externalId", "name",
                    "regionName", "hypervisorName", "openStackProjectId", "status", "adminState",
                    "facts", "lastSeenAt", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, 'RegionOne', $7, $8, $9, $10, $11, NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(cid)
            .bind(kind)
            .bind(ext)
            .bind(nm)
            .bind(hyp)
            .bind(osp)
            .bind(st)
            .bind(adm)
            .bind(facts)
            .execute(&pool)
            .await?;
        }

        let pg_store = Arc::new(PgCoreStore::new(pool));
        let (pg_state, _) = make_state(
            &pid.to_string(),
            &uid.to_string(),
            pg_store as Arc<dyn CoreStore>,
        )?;

        // Cloud actions in openstack_projects.rs
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "project-summaries",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"projectIds": ["os-p1"]}).to_string()),
        )
        .await?;
        let Json(po) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "project-overview",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"projectId": "os-p1"}).to_string()),
        )
        .await?;
        assert_eq!(po["hostsDown"].as_array().map(Vec::len), Some(1));
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "domain-summaries",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "domain-projects",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"domainId": "dom-a"}).to_string()),
        )
        .await?;
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "topology",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        let Json(reach) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "reach-of-instance",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"instanceId": "inst-1"}).to_string()),
        )
        .await?;
        assert_eq!(reach["hostCount"], 1);
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "host-of-machine",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"machineName": "web-01"}).to_string()),
        )
        .await?;
        let Json(mag) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "kubernetes-cluster-of-magnum-cluster",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"externalId": "mag-1"}).to_string()),
        )
        .await?;
        assert!(mag["link"].is_object());

        // storage-pool-ceph + confirm (invalid, missing ceph, link, isNotCeph, forget)
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"externalId": "pool-1"}).to_string()),
        )
        .await?;
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph-confirm",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"externalId": "pool-1"}).to_string())
        )
        .await
        .is_err());
        assert!(handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph-confirm",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(
                json!({"externalId": "pool-1", "cephClusterId": Uuid::new_v4().to_string()})
                    .to_string()
            )
        )
        .await
        .is_err());
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph-confirm",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(
                json!({"externalId": "pool-1", "cephClusterId": ceph_id.to_string()}).to_string(),
            ),
        )
        .await?;
        let Json(linked) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"externalId": "pool-1"}).to_string()),
        )
        .await?;
        assert_eq!(linked["link"]["state"], "linked");
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph-confirm",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"externalId": "pool-1", "isNotCeph": true}).to_string()),
        )
        .await?;
        let Json(not_ceph) = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"externalId": "pool-1"}).to_string()),
        )
        .await?;
        assert_eq!(not_ceph["link"]["state"], "not-ceph");
        let _ = handle_openstack_cloud_action(
            Arc::clone(&pg_state),
            "storage-pool-ceph-confirm",
            cid.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"externalId": "pool-1", "forget": true}).to_string()),
        )
        .await?;

        // Resource-scoped actions
        let _ = handle_openstack_resource_action(
            Arc::clone(&pg_state),
            "placement-of-host",
            host_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        let _ = handle_openstack_resource_action(
            Arc::clone(&pg_state),
            "placement-of-service",
            svc_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        let _ = handle_openstack_resource_action(
            Arc::clone(&pg_state),
            "placement-of-kubernetes-node",
            k8s_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"nodeName": "web-01"}).to_string()),
        )
        .await?;
        let _ = handle_openstack_resource_action(
            Arc::clone(&pg_state),
            "magnum-cluster-of-kubernetes-cluster",
            k8s_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        assert!(handle_openstack_resource_action(
            Arc::clone(&pg_state),
            "bogus",
            k8s_id.to_string(),
            headers,
            HashMap::new(),
            Bytes::new()
        )
        .await
        .is_err());

        Ok(())
    }
}
