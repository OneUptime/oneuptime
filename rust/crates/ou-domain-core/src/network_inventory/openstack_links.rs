//! The routes of what an OpenStack cloud is linked to: hosts, Kubernetes, services and Ceph.
//!
//! Each link is worked out on all of the project, and then told to who may read both of its ends:
//! to anybody else it is as if there were none.

use super::*;
use crate::openstack_across_products::{get_host_of_machine, get_reach_of_instance};
use crate::openstack_ceph::{
    ceph_status_of_pools, keep_ceph_answer, put_ceph_status, storage_pool_on_ceph, CephAnswer,
};
use crate::openstack_inventory::PartRow;
use crate::openstack_links::{
    kubernetes_cluster_of_magnum_cluster, magnum_cluster_of_kubernetes_cluster, placement_of_host,
    placement_of_kubernetes_node, placements_of_service, Placement,
};
use ou_openstack::links::ReachAcrossProducts;

fn parse_uuid_list<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<Uuid> {
    ids.filter_map(|id| Uuid::parse_str(id).ok()).collect()
}

/// Port of Node `OpenStackResourceAPI.keepReachCallerMayRead`: narrows `hosts`, `services`,
/// `kubernetesClusters`, and `kubernetesNodes` to rows the caller may read in their respective
/// products, recomputing counts with Node's exact formulas.
pub(super) async fn keep_reach_caller_may_read(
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

pub(super) async fn openstack_cloud_reach_of_instance(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let instance_id = ctx.required("instanceId")?;
    let now = now_of(ctx.state);
    let reach = read_of(get_reach_of_instance(ctx.pool, ctx.pid, ctx.cid, instance_id, now).await)?;
    answer(keep_reach_caller_may_read(ctx.state, ctx.project_id, ctx.props, reach).await?)
}

/// Which of these rows the caller may read: none where they may read no such thing at all.
async fn readable(
    ctx: &OpenStackCloudActionCtx<'_>,
    table_name: &str,
    ids: &[Uuid],
) -> Result<HashSet<Uuid>, DomainError> {
    rbac::filter_visible_ids_if_permitted(ctx.state, table_name, ctx.project_id, ctx.props, ids)
        .await
}

pub(super) async fn openstack_cloud_host_of_machine(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let machine_name = ctx.required("machineName")?;
    let found = read_of(get_host_of_machine(ctx.pool, ctx.pid, machine_name, ctx.cid).await)?;
    let host = match found {
        Some(host) => {
            let visible = readable(ctx, "Host", &[host.id]).await?;
            visible.contains(&host.id).then(|| {
                json!({
                    "_id": host.id,
                    "name": host.name,
                    "hostIdentifier": host.host_identifier,
                })
            })
        }
        None => None,
    };
    answer(json!({ "host": host }))
}

pub(super) async fn openstack_cloud_kubernetes_cluster_of_magnum_cluster(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let external_id = ctx.required("externalId")?;
    let found = kubernetes_cluster_of_magnum_cluster(ctx.pool, ctx.pid, ctx.cid, external_id).await;
    let link = match read_of(found)? {
        Some(link) => {
            let id = parse_uuid_list(std::iter::once(link.kubernetes_cluster_id.as_str()));
            let is_readable = !readable(ctx, "KubernetesCluster", &id).await?.is_empty();
            is_readable.then_some(link)
        }
        None => None,
    };
    answer(json!({ "link": link }))
}

/// How the Ceph clusters are that these pools are on, on their rows: as far as the caller may
/// read those clusters.
pub(super) async fn add_ceph_status(
    ctx: &OpenStackCloudActionCtx<'_>,
    rows: &mut [PartRow],
) -> Result<(), DomainError> {
    let found = read_of(ceph_status_of_pools(ctx.cloud(), rows, now_of(ctx.state)).await)?;
    let ids: Vec<Uuid> = found.iter().map(|(_, cluster_id, _)| *cluster_id).collect();
    let visible = readable(ctx, "CephCluster", &ids).await?;
    for (place, cluster_id, status) in found {
        if let Some(row) = rows
            .get_mut(place)
            .filter(|_| visible.contains(&cluster_id))
        {
            put_ceph_status(row, status);
        }
    }
    Ok(())
}

pub(super) async fn openstack_cloud_storage_pool_ceph(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let external_id = ctx.required("externalId")?;
    let on_ceph = read_of(storage_pool_on_ceph(ctx.cloud(), external_id, now_of(ctx.state)).await)?
        .ok_or_else(|| {
            DomainError::NotFound("That pool is not in this cloud's inventory".to_string())
        })?;
    let ids: Vec<Uuid> = on_ceph.clusters.iter().map(|cluster| cluster.id).collect();
    let visible = readable(ctx, "CephCluster", &ids).await?;
    answer(on_ceph.seen_by(&visible))
}

/// What somebody answers about what a cloud is built on is kept for everyone, so it takes the
/// permission to change the cloud: see [`handle_openstack_cloud_action`].
pub(super) async fn openstack_cloud_storage_pool_ceph_confirm(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let says = |name: &str| ctx.payload.get(name) == Some(&Value::Bool(true));
    let (what, not_found) = if says("forget") {
        (CephAnswer::Forget, "That pool is not in this project")
    } else {
        let what = if says("isNotCeph") {
            CephAnswer::NotOnCeph
        } else {
            let chosen = ctx
                .text("cephClusterId")
                .and_then(|id| Uuid::parse_str(id).ok());
            CephAnswer::On(chosen.ok_or_else(|| {
                DomainError::BadData("Choose a Ceph cluster, or say it isn't on Ceph".to_string())
            })?)
        };
        (
            what,
            "That pool or that Ceph cluster is not in this project",
        )
    };
    let external_id = ctx.required("externalId")?;
    // One that the caller may not read is answered as one that is not there.
    let may_choose = match what {
        CephAnswer::On(id) => readable(ctx, "CephCluster", &[id]).await?.contains(&id),
        CephAnswer::NotOnCeph | CephAnswer::Forget => true,
    };
    let is_kept = may_choose
        && read_of(keep_ceph_answer(ctx.cloud(), external_id, what, now_of(ctx.state)).await)?;
    if is_kept {
        Ok(Json(json!({})))
    } else {
        Err(DomainError::NotFound(not_found.to_string()))
    }
}

/// A placement names a cloud, an instance and whose it is, so the caller has to be able to read
/// that cloud (`keepPlacementsCallerMayRead`).
async fn keep_placements_caller_may_read<T>(
    state: &CoreDomainState,
    project_id: &str,
    props: &InteractionProps,
    found: impl IntoIterator<Item = T>,
    placement_of: impl Fn(&T) -> &Placement,
) -> Result<Vec<T>, DomainError> {
    let mut found: Vec<T> = found.into_iter().collect();
    let cloud_ids: Vec<Uuid> = found
        .iter()
        .map(|one| placement_of(one).open_stack_cloud_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let visible = rbac::filter_visible_ids_if_permitted(
        state,
        "OpenStackCloud",
        project_id,
        props,
        &cloud_ids,
    )
    .await?;
    found.retain(|one| visible.contains(&placement_of(one).open_stack_cloud_id));
    Ok(found)
}

/// The routes of another product's page, which are about its row and not about a cloud.
pub(super) async fn handle_openstack_resource_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    resource_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let id_text = parse_uuid(&resource_id, "Invalid resourceId.")?;
    let id = id_of_path(&id_text)?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (table_name, not_found) = match action {
        "placement-of-host" => ("Host", "Host not found"),
        "placement-of-service" => ("Service", "Service not found"),
        _ => ("KubernetesCluster", "Kubernetes cluster not found"),
    };
    rbac::assert_caller_may_read_row(&state, table_name, &id_text, &project_id, &props, not_found)
        .await?;

    let Some(pool) = state.store.pg_pool() else {
        // Only a store of a test has no database, and it holds no cloud.
        return Ok(Json(
            json!({ "placement": null, "placements": [], "link": null }),
        ));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let one = |found: Option<Placement>| {
        keep_placements_caller_may_read(&state, &project_id, &props, found, |one| one)
    };
    match action {
        "placement-of-host" => {
            let found = one(read_of(placement_of_host(pool, pid, id).await)?).await?;
            answer(json!({ "placement": found.first() }))
        }
        "placement-of-kubernetes-node" => {
            let node_name = body_opt_str(&payload, "nodeName")
                .ok_or_else(|| DomainError::BadData("nodeName is required".to_string()))?;
            let found = read_of(placement_of_kubernetes_node(pool, pid, id, node_name).await)?;
            answer(json!({ "placement": one(found).await?.first() }))
        }
        "placement-of-service" => {
            // Its telemetry calls it by the name it was first reported with, whatever it is
            // called since.
            let telemetry_name: Option<Option<String>> = read_of(
                sqlx::query_scalar(
                    r#"SELECT COALESCE(NULLIF("telemetryServiceName", ''), "name") FROM "Service"
                       WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(pid)
                .fetch_optional(pool)
                .await,
            )?;
            let telemetry_name = telemetry_name
                .flatten()
                .ok_or_else(|| DomainError::NotFound(not_found.to_string()))?;
            let now = now_of(&state);
            let found = read_of(placements_of_service(pool, pid, &telemetry_name, now).await)?;
            let placements =
                keep_placements_caller_may_read(&state, &project_id, &props, found, |one| {
                    &one.placement
                })
                .await?;
            answer(json!({ "placements": placements }))
        }
        "magnum-cluster-of-kubernetes-cluster" => {
            let found = read_of(magnum_cluster_of_kubernetes_cluster(pool, pid, id).await)?;
            let link = match found {
                Some(link) => {
                    let cloud = parse_uuid_list(std::iter::once(link.open_stack_cloud_id.as_str()));
                    let visible = rbac::filter_visible_ids_if_permitted(
                        &state,
                        "OpenStackCloud",
                        &project_id,
                        &props,
                        &cloud,
                    )
                    .await?;
                    (!visible.is_empty()).then_some(link)
                }
                None => None,
            };
            answer(json!({ "link": link }))
        }
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack resource action \"{other}\"."
        ))),
    }
}
