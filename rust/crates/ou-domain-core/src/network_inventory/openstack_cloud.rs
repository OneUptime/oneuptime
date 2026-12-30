//! The routes of `POST /openstack-resource/<action>/...`: who may ask, what a request says, and
//! which read of the cloud's inventory answers it.

use super::*;
use crate::openstack_across_products::{get_reach_of_part, ReachOfPartInput};
use crate::openstack_inventory::attention::{attention, Question, ROWS_PER_KIND};
use crate::openstack_inventory::overview::{
    bare_metal_classes, bare_metal_failed_nodes, counted_column, counts, inventory_summary,
    region_summaries, top_consumers,
};
use crate::openstack_inventory::projects::{
    domain_projects, domain_summaries, page_of_projects, project_overview,
};
use crate::openstack_inventory::topology::topology;
use crate::openstack_inventory::{
    read_part, read_whole_kind, rows_after, Cloud, RowsQuery, KINDS, ROWS_PER_READ,
};
use ou_openstack::links::ReachAcrossProducts;
use ou_telemetry::inventory::openstack::kind;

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

/// The longest search of a cloud's workers, in characters (`MAX_SERVICE_SEARCH_LENGTH`).
const LONGEST_SEARCH: usize = 255;
/// The longest name a resource class can have (`OPENSTACK_BARE_METAL_RESOURCE_CLASS_MAX_LENGTH`).
const LONGEST_RESOURCE_CLASS: usize = 255;

/// A request about one cloud, from somebody who may read it.
pub(super) struct OpenStackCloudActionCtx<'a> {
    pub(super) state: &'a CoreDomainState,
    pub(super) project_id: &'a str,
    pub(super) pool: &'a PgPool,
    pub(super) pid: Uuid,
    pub(super) cid: Uuid,
    pub(super) props: &'a InteractionProps,
    pub(super) payload: &'a Map<String, Value>,
}

impl OpenStackCloudActionCtx<'_> {
    pub(super) fn cloud(&self) -> Cloud<'_> {
        Cloud {
            pool: self.pool,
            project_id: self.pid,
            id: self.cid,
        }
    }

    /// A text the request names, and none where it is empty or no text.
    pub(super) fn text(&self, name: &str) -> Option<&str> {
        self.payload
            .get(name)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    }

    /// The kind of part the request names, where it is one.
    fn kind(&self) -> Option<&str> {
        self.text("kind").filter(|name| KINDS.contains(name))
    }

    /// A text the request has to name.
    pub(super) fn required(&self, name: &str) -> Result<&str, DomainError> {
        self.text(name)
            .ok_or_else(|| DomainError::BadData(format!("{name} is required")))
    }

    /// The region to read, when the request names one. Nothing named reads the whole cloud.
    fn region_name(&self) -> Result<Option<&str>, DomainError> {
        match self.payload.get("regionName") {
            None | Some(Value::Null | Value::String(_)) => Ok(self.text("regionName")),
            Some(_) => Err(DomainError::BadData(
                "regionName must be a string".to_string(),
            )),
        }
    }

    /// The OpenStack projects the request is about.
    fn project_ids(&self) -> Result<Vec<&str>, DomainError> {
        self.payload
            .get("projectIds")
            .and_then(Value::as_array)
            .and_then(|ids| {
                ids.iter()
                    .map(|id| id.as_str().filter(|id| !id.is_empty()))
                    .collect()
            })
            .ok_or_else(|| DomainError::BadData("projectIds must be a list of IDs".to_string()))
    }

    /// The resource class whose failed nodes are asked for: `None` for the nodes with none.
    fn resource_class(&self) -> Result<Option<&str>, DomainError> {
        match self.payload.get("resourceClass") {
            Some(Value::Null) => Ok(None),
            Some(Value::String(class)) if class.chars().count() <= LONGEST_RESOURCE_CLASS => {
                Ok(Some(class))
            }
            _ => Err(DomainError::BadData(
                "Name the resource class to list the failed nodes of, or null for the nodes with none."
                    .to_string(),
            )),
        }
    }
}

pub(super) const OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE: &str =
    "See who this tells first: open its preview again, and turn it on from there.";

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

pub(super) fn body_opt_str<'a>(body: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// What a read of the inventory brought, or that it could not be read.
pub(super) fn read_of<T>(read: Result<T, sqlx::Error>) -> Result<T, DomainError> {
    read.map_err(|error| {
        DomainError::ServiceUnavailable(format!(
            "The inventory of the OpenStack cloud could not be read: {error}"
        ))
    })
}

/// The answer to a request.
pub(super) fn answer(of: impl Serialize) -> Result<Json<Value>, DomainError> {
    serde_json::to_value(of).map(Json).map_err(|error| {
        DomainError::Internal(format!(
            "The answer about the OpenStack cloud could not be written: {error}"
        ))
    })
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
    let right = if is_write {
        DatabaseRequestType::Update
    } else {
        DatabaseRequestType::Read
    };
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, is_write).await?;
    if is_write {
        assert_server_product_is_on(&state, ProductKey::OpenStack).await?;
    }
    check_dynamic_model_permission("OpenStackCloud", &props, right)?;

    let Some(pool) = state.store.pg_pool() else {
        // Only a store of a test has no database, and it holds no cloud.
        if is_write {
            return Err(DomainError::BadData(
                "OpenStack inventory updates require PostgreSQL storage.".to_string(),
            ));
        }
        return Ok(Json(json!({})));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(&cid_str)
        .map_err(|_| DomainError::BadData("Invalid cloudId.".to_string()))?;
    rbac::verify_openstack_cloud_for_caller(&state, pool, &project_id, pid, cid, &props, right)
        .await?;

    let ctx = OpenStackCloudActionCtx {
        state: &state,
        project_id: &project_id,
        pool,
        pid,
        cid,
        props: &props,
        payload: &payload,
    };
    match action {
        "blast-radius" => openstack_cloud_blast_radius(&ctx).await,
        "reach-of-instance" => openstack_cloud_reach_of_instance(&ctx).await,
        "host-of-machine" => openstack_cloud_host_of_machine(&ctx).await,
        "kubernetes-cluster-of-magnum-cluster" => {
            openstack_cloud_kubernetes_cluster_of_magnum_cluster(&ctx).await
        }
        "storage-pool-ceph" => openstack_cloud_storage_pool_ceph(&ctx).await,
        "storage-pool-ceph-confirm" => openstack_cloud_storage_pool_ceph_confirm(&ctx).await,
        _ => read_openstack_inventory(&ctx, action).await,
    }
}

/// What a failed part takes with it, of its cloud and beyond.
async fn openstack_cloud_blast_radius(
    ctx: &OpenStackCloudActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let (Some(part_kind), Some(external_id)) = (ctx.kind(), ctx.text("externalId")) else {
        return Err(DomainError::BadData(
            "kind and externalId are required".to_string(),
        ));
    };
    let row = read_of(read_part(ctx.cloud(), part_kind, external_id).await)?.ok_or_else(|| {
        DomainError::NotFound("That part is not in this cloud's inventory".to_string())
    })?;
    let part = ReachPart {
        kind: row.kind,
        name: row.name,
        region_name: row.region_name,
        hypervisor_name: row.hypervisor_name,
        external_id: Some(row.external_id),
        facts: row.facts,
    };
    let mut radius =
        read_of(openstack_blast_radius(ctx.pool, ctx.pid, ctx.cid, &part, false).await)?;
    radius.across_products = match reach_beyond_the_cloud(ctx, &part).await {
        Ok(reach) => reach,
        // One more thing to know: the page still has what the cloud itself says.
        Err(error) => {
            tracing::warn!(%error, "What a part of an OpenStack cloud reaches beyond it could not be read");
            None
        }
    };
    answer(radius)
}

/// What a part reaches beyond its cloud, as much of it as the caller may read.
async fn reach_beyond_the_cloud(
    ctx: &OpenStackCloudActionCtx<'_>,
    part: &ReachPart,
) -> Result<Option<ReachAcrossProducts>, DomainError> {
    let input = ReachOfPartInput {
        kind: &part.kind,
        name: part.name.as_deref(),
        region_name: part.region_name.as_deref(),
        hypervisor_name: part.hypervisor_name.as_deref(),
        facts: part.facts.as_ref(),
    };
    let reach =
        read_of(get_reach_of_part(ctx.pool, ctx.pid, ctx.cid, &input, now_of(ctx.state)).await)?;
    match reach {
        Some(reach) => keep_reach_caller_may_read(ctx.state, ctx.project_id, ctx.props, reach)
            .await
            .map(Some),
        None => Ok(None),
    }
}

/// The actions that one read of the inventory answers.
async fn read_openstack_inventory(
    ctx: &OpenStackCloudActionCtx<'_>,
    action: &str,
) -> Result<Json<Value>, DomainError> {
    let cloud = ctx.cloud();
    let now = now_of(ctx.state);
    match action {
        "inventory-summary" => answer(read_of(inventory_summary(cloud, ctx.region_name()?).await)?),
        "region-summaries" => answer(json!({ "regions": read_of(region_summaries(cloud).await)? })),
        "top-consumers" => answer(read_of(top_consumers(cloud, ctx.region_name()?).await)?),
        "bare-metal-classes" => {
            let classes = read_of(bare_metal_classes(cloud, ctx.region_name()?).await)?;
            answer(json!({ "classes": classes }))
        }
        "bare-metal-failed-nodes" => {
            let class = ctx.resource_class()?;
            let region_name = ctx.region_name()?;
            answer(read_of(
                bare_metal_failed_nodes(cloud, class, region_name).await,
            )?)
        }
        "needs-attention" => {
            let question = Question {
                region_name: ctx.region_name()?,
                project_ids: None,
                rows_per_kind: ROWS_PER_KIND,
            };
            let mut found = read_of(attention(cloud, question, now).await)?;
            if let Err(error) = add_ceph_status(ctx, &mut found.rows).await {
                // What the cloud itself says of its pools still stands.
                tracing::warn!(%error, "How the Ceph clusters of an OpenStack cloud's pools are could not be read");
            }
            answer(found)
        }
        "services" => {
            let search: Option<String> = ctx
                .text("search")
                .map(|search| search.trim().chars().take(LONGEST_SEARCH).collect());
            let search = search.as_deref().filter(|search| !search.is_empty());
            let workers = read_of(read_whole_kind(cloud, kind::SERVICE, None, search).await)?;
            answer(json!({ "workers": workers.rows, "leftOut": workers.left_out }))
        }
        "rows" => {
            let query = RowsQuery {
                kind: ctx.kind().ok_or_else(|| {
                    DomainError::BadData("That is not a kind of OpenStack resource".to_string())
                })?,
                after_external_id: ctx.text("afterExternalId"),
                region_name: ctx.text("regionName"),
                status: ctx.text("status"),
                limit: ctx
                    .payload
                    .get("limit")
                    .and_then(Value::as_i64)
                    .filter(|limit| *limit != 0)
                    .unwrap_or(ROWS_PER_READ),
            };
            answer(read_of(rows_after(cloud, &query).await)?)
        }
        "counts" => {
            let of = ctx.text("kind").unwrap_or_default();
            let column = counted_column(of, ctx.text("by").unwrap_or_default());
            let column = column.ok_or_else(|| {
                DomainError::BadData("That kind can not be counted by that".to_string())
            })?;
            answer(json!({ "rows": read_of(counts(cloud, of, column).await)? }))
        }
        "project-summaries" => {
            let project_ids = ctx.project_ids()?;
            answer(read_of(page_of_projects(cloud, &project_ids, now).await)?)
        }
        "project-overview" => {
            let project_id = ctx.required("projectId")?;
            answer(read_of(project_overview(cloud, project_id, now).await)?)
        }
        "domain-summaries" => {
            answer(json!({ "summaries": read_of(domain_summaries(cloud).await)? }))
        }
        "domain-projects" => {
            let domain_id = ctx.required("domainId")?;
            answer(read_of(domain_projects(cloud, domain_id).await)?)
        }
        "topology" => answer(read_of(topology(cloud, ctx.region_name()?, now).await)?),
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack cloud action \"{other}\"."
        ))),
    }
}
