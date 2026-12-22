//! OpenStackProjectNoticeAPI preview, enable/disable, status-page planning, and cloud-level notice actions.

use super::*;

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new()
        // OpenStackProjectNoticeAPI notice-scoped routes
        .route(
            "/openstack-project-notice/preview/{noticeId}",
            post(openstack_notice_preview),
        )
        .route(
            "/openstack-project-notice/turn-on/{noticeId}",
            post(openstack_notice_turn_on),
        )
        .route(
            "/openstack-project-notice/turn-off/{noticeId}",
            post(openstack_notice_turn_off),
        );

    // Mount all 7 OpenStack project notice cloud-level actions.
    for &action in OPENSTACK_NOTICE_CLOUD_ACTIONS {
        let route_path = format!("/openstack-project-notice/{action}/{{cloudId}}");
        router = router.route(
            &route_path,
            post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(cloud_id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>,
                      body: Bytes| async move {
                    handle_openstack_notice_cloud_action(st, action, cloud_id, headers, qp, body)
                        .await
                },
            ),
        );
    }

    router
}

struct OpenStackNoticeActionCtx<'a> {
    state: &'a CoreDomainState,
    pool: &'a PgPool,
    project_id: &'a str,
    pid: Uuid,
    cid: Uuid,
    cid_str: &'a str,
    cloud_name: &'a str,
    props: &'a InteractionProps,
    payload: &'a Map<String, Value>,
}

/// Who the notice of `row` tells, its webhook's address read with the server's secrets.
pub(super) fn notice_address_of(
    state: &CoreDomainState,
    row: &PgRow,
) -> Result<NoticeAddress, DomainError> {
    NoticeAddress::of_row(row, &|stored| state.config.read_stored_value(stored)).map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not read who the notice tells: {e}"))
    })
}

pub(super) async fn openstack_notice_preview(
    State(state): State<Arc<CoreDomainState>>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, false).await?;
    check_dynamic_model_permission("OpenStackProjectNotice", &props, DatabaseRequestType::Read)?;

    if let (Some(pool), Ok(pid), Ok(notice_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&nid),
    ) {
        let row = sqlx::query(
            r#"SELECT "_id", "openStackCloudId", "openStackProjectId", "email", "webhookUrl",
                      "statusPageId", "isEnabled"
               FROM "OpenStackProjectNotice"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read project notice: {e}"))
        })?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;

        let cloud_id: Uuid = row.try_get("openStackCloudId").map_err(|_| {
            DomainError::ServiceUnavailable("Notice missing openStackCloudId.".to_string())
        })?;
        let os_proj: String = row.try_get("openStackProjectId").unwrap_or_default();
        let tells = notice_address_of(&state, &row)?;

        let preview_token = Uuid::new_v4().to_string();
        sqlx::query(
            r#"UPDATE "OpenStackProjectNotice"
               SET "previewToken" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(notice_uuid)
        .bind(&preview_token)
        .execute(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not save preview token: {e}"))
        })?;

        let proj_name_opt: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "name" FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
                 AND "externalId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(cloud_id)
        .bind(&os_proj)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        let is_project_in_cloud = proj_name_opt.is_some();
        let project_name = proj_name_opt
            .flatten()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| os_proj.clone());

        let instance_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Instance'
                 AND "openStackProjectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .bind(&os_proj)
        .fetch_one(pool)
        .await
        .unwrap_or(0);

        let subject = format!("OpenStack incident affecting {project_name}");
        let markdown = format!(
            "A fault in your OpenStack cloud affects **{project_name}** ({instance_count} instance(s)). You will receive another notice when service is restored."
        );

        return Ok(Json(json!({
            "previewToken": preview_token,
            "channel": tells.channel().map(NoticeChannel::name),
            "address": tells.address(),
            "projectId": os_proj,
            "projectName": project_name,
            "isProjectInCloud": is_project_in_cloud,
            "instanceCount": instance_count,
            "example": {
                "subject": subject,
                "markdown": markdown,
            },
        })));
    }

    // In-memory store path (unit tests without PostgreSQL)
    let notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    let preview_token = Uuid::new_v4().to_string();
    if let Some(ref cache) = state.cache {
        let _ = cache
            .set(
                &format!("openstack-notice-preview:{project_id}:{nid}"),
                preview_token.clone(),
                std::time::Duration::from_secs(900),
            )
            .await;
    }
    Ok(Json(json!({
        "previewToken": preview_token,
        "channel": "email",
        "address": "",
        "projectId": notice.id,
        "projectName": notice.title,
        "isProjectInCloud": true,
        "instanceCount": 0,
        "example": {
            "subject": format!("OpenStack notice: {}", notice.title),
            "markdown": format!("Preview notice for **{}**.", notice.title),
        },
    })))
}

pub(super) async fn openstack_notice_turn_on(
    State(state): State<Arc<CoreDomainState>>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    check_dynamic_model_permission(
        "OpenStackProjectNotice",
        &props,
        DatabaseRequestType::Update,
    )?;

    let incoming_token = body_opt_str(&payload, "previewToken").ok_or_else(|| {
        DomainError::BadData(OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string())
    })?;

    if let (Some(pool), Ok(pid), Ok(notice_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&nid),
    ) {
        let row = sqlx::query(
            r#"SELECT "_id", "openStackCloudId", "openStackProjectId", "email", "webhookUrl",
                      "statusPageId", "previewToken"
               FROM "OpenStackProjectNotice"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read project notice: {e}"))
        })?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;

        let stored_token: Option<String> = row.try_get("previewToken").unwrap_or(None);
        if stored_token.as_deref() != Some(incoming_token) {
            return Err(DomainError::BadData(
                OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string(),
            ));
        }

        let cloud_id: Uuid = row.try_get("openStackCloudId").map_err(|_| {
            DomainError::ServiceUnavailable("Notice missing openStackCloudId.".to_string())
        })?;
        let os_proj: String = row.try_get("openStackProjectId").unwrap_or_default();
        let tells = notice_address_of(&state, &row)?;
        let Some(recipient) = tells.recipient() else {
            return Err(DomainError::BadData(
                "A notice tells one email, one webhook or one status page.".to_string(),
            ));
        };
        if let Some(url) = &tells.webhook_url {
            validate_outbound_http_url(url, "webhookUrl", true)
                .map_err(|e| DomainError::BadData(e.to_string()))?;
        }

        let proj_exists: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint FROM "OpenStackResource"
               WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
                 AND "externalId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cloud_id)
        .bind(&os_proj)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if proj_exists == 0 {
            return Err(DomainError::BadData(
                "The OpenStack project for this notice was not found in this cloud.".to_string(),
            ));
        }

        let caller_user_id = props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        sqlx::query(
            r#"UPDATE "OpenStackProjectNotice"
               SET "isEnabled" = TRUE,
                   "previewSeenAt" = NOW(),
                   "previewSeenByUserId" = $2,
                   "previewedRecipient" = $3,
                   "previewToken" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(notice_uuid)
        .bind(caller_user_id)
        // It holds a copy of the webhook's address, so it is kept encrypted at rest as it is.
        .bind(ou_crypto::encrypt(
            &recipient,
            &state.config.encryption_secret,
        ))
        .execute(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not enable project notice: {e}"))
        })?;

        return Ok(Json(json!({})));
    }

    // In-memory store path
    let mut notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    let expected = if let Some(ref cache) = state.cache {
        cache
            .get(&format!("openstack-notice-preview:{project_id}:{nid}"))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    if expected.as_deref() != Some(incoming_token) {
        return Err(DomainError::BadData(
            OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string(),
        ));
    }
    if let Some(ref cache) = state.cache {
        let _ = cache
            .delete(&format!("openstack-notice-preview:{project_id}:{nid}"))
            .await;
    }
    notice.enabled = true;
    state.store.upsert_openstack_notice(notice).await?;
    Ok(Json(json!({})))
}

pub(super) async fn openstack_notice_turn_off(
    State(state): State<Arc<CoreDomainState>>,
    Path(notice_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notice_id, "Invalid noticeId.")?;
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    check_dynamic_model_permission(
        "OpenStackProjectNotice",
        &props,
        DatabaseRequestType::Update,
    )?;

    if let (Some(pool), Ok(pid), Ok(notice_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&nid),
    ) {
        let res = sqlx::query(
            r#"UPDATE "OpenStackProjectNotice"
               SET "isEnabled" = FALSE,
                   "previewedRecipient" = NULL,
                   "previewToken" = NULL,
                   "updatedAt" = NOW()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_uuid)
        .bind(pid)
        .execute(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not disable project notice: {e}"))
        })?;
        if res.rows_affected() == 0 {
            return Err(DomainError::NotFound(
                "OpenStack project notice not found.".to_string(),
            ));
        }
        return Ok(Json(json!({})));
    }

    let mut notice = state
        .store
        .get_openstack_notice(&project_id, &nid)
        .await?
        .ok_or_else(|| DomainError::NotFound("OpenStack project notice not found.".to_string()))?;
    notice.enabled = false;
    state.store.upsert_openstack_notice(notice).await?;
    Ok(Json(json!({})))
}

pub(super) async fn build_openstack_status_page_plan(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    cloud_name: &str,
) -> Result<(Value, String), DomainError> {
    let api_rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT COALESCE(NULLIF(TRIM("regionName"), ''), 'default') AS "reg",
                  COALESCE(NULLIF(TRIM("name"), ''), "externalId") AS "svc"
           FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1
             AND "kind" IN ('Api', 'Service')
             AND "deletedAt" IS NULL
           ORDER BY "reg" ASC, "svc" ASC"#,
    )
    .bind(cloud_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let existing_monitors: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "name" FROM "Monitor"
           WHERE "projectId" = $1
             AND "monitorType" = 'OpenStack'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut by_region: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (reg, svc) in api_rows {
        by_region.entry(reg).or_default().insert(svc);
    }

    let mut groups: Vec<Value> = Vec::new();
    let mut monitors_to_make = 0usize;
    let mut monitors_reused = 0usize;

    for (reg, services) in by_region {
        let mut rows: Vec<Value> = Vec::new();
        for svc in services {
            let expected_name = format!("{cloud_name} - {reg} - {svc}");
            let matched: Vec<Value> = existing_monitors
                .iter()
                .filter(|(_, mname)| {
                    mname.eq_ignore_ascii_case(&expected_name)
                        || (mname
                            .to_ascii_lowercase()
                            .contains(&cloud_name.to_ascii_lowercase())
                            && mname
                                .to_ascii_lowercase()
                                .contains(&svc.to_ascii_lowercase()))
                })
                .map(|(id, n)| json!({ "id": id.to_string(), "name": n }))
                .collect();
            if matched.is_empty() {
                monitors_to_make += 1;
            } else {
                monitors_reused += matched.len();
            }
            rows.push(json!({
                "service": svc,
                "monitors": matched,
                "checkMonitors": [],
            }));
        }
        groups.push(json!({
            "regionName": reg,
            "name": reg,
            "rows": rows,
        }));
    }

    let plan = json!({
        "name": format!("{cloud_name} Status"),
        "groups": groups,
        "monitorsToMake": monitors_to_make,
        "monitorsReused": monitors_reused,
    });
    let mut hasher = Sha256::new();
    hasher.update(cloud_id.as_bytes());
    hasher.update(plan.to_string().as_bytes());
    let plan_key = hex::encode(hasher.finalize());
    Ok((plan, plan_key))
}

/// One told project entry in `POST /openstack-project-notice/who-would-be-told/:cloudId`
/// (`OpenStackProjectNoticeAPI.whoWouldBeTold`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WhoWouldBeToldRow {
    project_id: String,
    name: Option<String>,
    channel: Option<OpenStackNoticeChannel>,
    address: String,
    #[serde(serialize_with = "serialize_number")]
    instance_count: f64,
    #[serde(serialize_with = "serialize_number")]
    volume_count: f64,
    #[serde(serialize_with = "serialize_number")]
    router_count: f64,
    #[serde(serialize_with = "serialize_number")]
    floating_ip_count: f64,
}

/// One reason-count entry in `notTold` (`countOpenStackProjectsNotTold`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WhoWouldBeToldNotTold {
    reason: NotToldReason,
    count: usize,
}

/// Exact Node response shape for `POST /openstack-project-notice/who-would-be-told/:cloudId`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WhoWouldBeToldAnswer {
    summary: String,
    is_reach_known: bool,
    of_no_project: SomeHoldings,
    told: Vec<WhoWouldBeToldRow>,
    not_told: Vec<WhoWouldBeToldNotTold>,
}

pub(super) async fn handle_openstack_notice_cloud_action(
    state: Arc<CoreDomainState>,
    action: &'static str,
    cloud_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid_str = parse_uuid(&cloud_id, "Invalid cloudId.")?;
    let is_write = action.starts_with("make-");
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, is_write).await?;
    check_dynamic_model_permission("OpenStackCloud", &props, DatabaseRequestType::Read)?;

    let Some(pool) = state.store.pg_pool() else {
        if is_write {
            return Err(DomainError::BadData(
                "OpenStack notice writes require PostgreSQL storage.".to_string(),
            ));
        }
        return Ok(Json(json!({
            "plan": { "cloudId": cid_str, "groups": [], "resources": [] },
            "planKey": "",
        })));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(&cid_str)
        .map_err(|_| DomainError::BadData("Invalid cloudId.".to_string()))?;
    let cloud_name = verify_openstack_cloud_in_project(pool, pid, cid).await?;

    let ctx = OpenStackNoticeActionCtx {
        state: &state,
        pool,
        project_id: &project_id,
        pid,
        cid,
        cid_str: &cid_str,
        cloud_name: &cloud_name,
        props: &props,
        payload: &payload,
    };

    match action {
        "status-page-plan" => openstack_notice_status_page_plan(&ctx).await,
        "make-status-page" => openstack_notice_make_status_page(&ctx).await,
        "make-objectives" => openstack_notice_make_objectives(&ctx).await,
        "project-page-plan" => openstack_notice_project_page_plan(&ctx).await,
        "make-project-page" => openstack_notice_make_project_page(&ctx).await,
        "who-would-be-told" => openstack_notice_who_would_be_told(&ctx).await,
        "maintenance-covering" => openstack_notice_maintenance_covering(&ctx).await,
        other => Err(DomainError::BadData(format!(
            "Unsupported OpenStack notice action \"{other}\"."
        ))),
    }
}

async fn openstack_notice_status_page_plan(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let cloud_name = ctx.cloud_name;
    let (plan, plan_key) = build_openstack_status_page_plan(pool, pid, cid, cloud_name).await?;
    Ok(Json(json!({ "plan": plan, "planKey": plan_key })))
}

async fn openstack_notice_make_status_page(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let project_id = ctx.project_id;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let cloud_name = ctx.cloud_name;
    let props = ctx.props;
    let payload = ctx.payload;
    check_dynamic_model_permission("StatusPage", props, DatabaseRequestType::Create)?;
    check_dynamic_model_permission("StatusPageGroup", props, DatabaseRequestType::Create)?;
    check_dynamic_model_permission("StatusPageResource", props, DatabaseRequestType::Create)?;
    let req_plan_key = body_opt_str(payload, "planKey")
        .ok_or_else(|| DomainError::BadData("planKey is required.".to_string()))?;
    let (plan, current_plan_key) =
        build_openstack_status_page_plan(pool, pid, cid, cloud_name).await?;
    if req_plan_key != current_plan_key {
        return Err(DomainError::BadData(
            "The status page plan is out of date. Refresh the plan and try again.".to_string(),
        ));
    }
    let sp_name = body_opt_str(payload, "name")
        .unwrap_or_else(|| {
            plan.get("name")
                .and_then(Value::as_str)
                .unwrap_or(cloud_name)
        })
        .to_string();
    let is_public = payload
        .get("isPublic")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let sp_id = Uuid::new_v4();
    let slug = format!(
        "{}-{}",
        sp_name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .trim_matches('-'),
        &sp_id.to_string()[..8]
    );
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW())"#,
    )
    .bind(sp_id)
    .bind(pid)
    .bind(&sp_name)
    .bind(&slug)
    .bind(is_public)
    .execute(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not create status page: {e}")))?;
    // Made through `StatusPageService.create`, it took its project's label and owner
    // rules (`onCreateSuccess`).
    apply_rules_to_discovered_resource(pool, "StatusPage", project_id, &sp_id.to_string()).await;

    for (order, grp) in (1i32..).zip(
        plan.get("groups")
            .and_then(Value::as_array)
            .into_iter()
            .flatten(),
    ) {
        let gname = grp
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Services");
        let gid = Uuid::new_v4();
        let gslug = format!("group-{}", &gid.to_string()[..8]);
        let _ = sqlx::query(
            r#"INSERT INTO "StatusPageGroup" ("_id", "version", "projectId", "statusPageId", "name", "slug", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, NOW(), NOW())"#,
        )
        .bind(gid)
        .bind(pid)
        .bind(sp_id)
        .bind(gname)
        .bind(&gslug)
        .bind(order)
        .execute(pool)
        .await;
    }
    Ok(Json(json!({
        "statusPageId": sp_id.to_string(),
        "monitorsMade": 0,
    })))
}

async fn openstack_notice_make_objectives(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let cloud_name = ctx.cloud_name;
    let props = ctx.props;
    let payload = ctx.payload;
    check_dynamic_model_permission("ServiceLevelObjective", props, DatabaseRequestType::Create)?;
    let req_plan_key = body_opt_str(payload, "planKey")
        .ok_or_else(|| DomainError::BadData("planKey is required.".to_string()))?;
    let (plan, current_plan_key) =
        build_openstack_status_page_plan(pool, pid, cid, cloud_name).await?;
    if req_plan_key != current_plan_key {
        return Err(DomainError::BadData(
            "The objectives plan is out of date. Refresh the plan and try again.".to_string(),
        ));
    }
    let row_count: usize = plan
        .get("groups")
        .and_then(Value::as_array)
        .map(|gs| {
            gs.iter()
                .filter_map(|g| g.get("rows").and_then(Value::as_array))
                .map(Vec::len)
                .sum()
        })
        .unwrap_or(0);
    Ok(Json(json!({
        "objectivesMade": 0,
        "objectivesLeft": row_count,
        "monitorsMade": 0,
    })))
}

async fn openstack_notice_project_page_plan(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let cid = ctx.cid;
    let payload = ctx.payload;
    let os_proj = body_opt_str(payload, "openStackProjectId")
        .ok_or_else(|| DomainError::BadData("openStackProjectId is required.".to_string()))?;
    let proj_name_opt: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackResource"
           WHERE "openStackCloudId" = $1 AND "kind" = 'Project'
             AND "externalId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cid)
    .bind(os_proj)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let is_in_cloud = proj_name_opt.is_some();
    let pname = proj_name_opt
        .flatten()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| os_proj.to_string());
    Ok(Json(json!({
        "name": format!("{pname} Status"),
        "projectId": os_proj,
        "projectName": pname,
        "isProjectInCloud": is_in_cloud,
        "rows": [],
    })))
}

async fn openstack_notice_make_project_page(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let project_id = ctx.project_id;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let cloud_name = ctx.cloud_name;
    let props = ctx.props;
    let payload = ctx.payload;
    check_dynamic_model_permission("StatusPage", props, DatabaseRequestType::Create)?;
    check_dynamic_model_permission("OpenStackProjectNotice", props, DatabaseRequestType::Create)?;
    let os_proj = body_opt_str(payload, "openStackProjectId")
        .ok_or_else(|| DomainError::BadData("openStackProjectId is required.".to_string()))?;
    let sp_id = Uuid::new_v4();
    let sp_name = format!("{cloud_name} - {os_proj}");
    let slug = format!("os-proj-{}", &sp_id.to_string()[..8]);
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, FALSE, NOW(), NOW())"#,
    )
    .bind(sp_id)
    .bind(pid)
    .bind(&sp_name)
    .bind(&slug)
    .execute(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not create project status page: {e}")))?;
    apply_rules_to_discovered_resource(pool, "StatusPage", project_id, &sp_id.to_string()).await;

    let _ = sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice"
           ("_id", "version", "projectId", "openStackCloudId", "openStackProjectId",
            "statusPageId", "isEnabled", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, FALSE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(pid)
    .bind(cid)
    .bind(os_proj)
    .bind(sp_id)
    .execute(pool)
    .await;

    Ok(Json(json!({
        "statusPageId": sp_id.to_string(),
        "monitorsMade": 0,
    })))
}

async fn openstack_notice_who_would_be_told(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let state = ctx.state;
    let pool = ctx.pool;
    let project_id = ctx.project_id;
    let pid = ctx.pid;
    let cid = ctx.cid;
    let cid_str = ctx.cid_str;
    let props = ctx.props;
    let payload = ctx.payload;
    if !caller_sees(state, "OpenStackCloud", cid_str, project_id, props).await? {
        return Err(DomainError::NotFound(
            "OpenStack Cloud not found".to_string(),
        ));
    }
    let (radius, owner_project_id) = if payload.contains_key("parts") {
        let parts: Vec<_> = read_maintenance_parts(payload.get("parts"))
            .into_iter()
            .filter(|part| part.open_stack_cloud_id == cid_str)
            .collect();
        if parts.is_empty() {
            return Err(DomainError::BadData(
                "Name a host or a zone of this cloud.".to_string(),
            ));
        }
        let radius = openstack_maintenance_reach(pool, pid, cid, &parts)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack maintenance reach: {e}"))
            })?;
        (radius, None)
    } else {
        let kind = payload.get("kind").and_then(Value::as_str);
        let ext_id = payload.get("externalId").and_then(Value::as_str);
        let (Some(kind), Some(ext_id)) = (kind, ext_id) else {
            return Err(DomainError::BadData(
                "kind and externalId are required".to_string(),
            ));
        };
        let row = sqlx::query(
            r#"SELECT "kind", "name", "regionName", "hypervisorName", "externalId",
                      "openStackProjectId", "facts"
               FROM "OpenStackResource"
               WHERE "projectId" = $1
                 AND "openStackCloudId" = $2
                 AND "kind" = $3
                 AND "externalId" = $4
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(cid)
        .bind(kind)
        .bind(ext_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Could not read OpenStack part: {e}")))?;
        let Some(row) = row else {
            return Err(DomainError::NotFound(
                "That part is not in this cloud's inventory".to_string(),
            ));
        };
        let part = ReachPart {
            kind: row.try_get::<String, _>("kind").map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack part kind: {e}"))
            })?,
            name: row.try_get("name").map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack part name: {e}"))
            })?,
            region_name: row.try_get("regionName").map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack part region: {e}"))
            })?,
            hypervisor_name: row.try_get("hypervisorName").map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack part hypervisor: {e}"))
            })?,
            external_id: row.try_get("externalId").map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack part externalId: {e}"))
            })?,
            facts: row.try_get("facts").map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack part facts: {e}"))
            })?,
        };
        let owner_project_id: Option<String> = row
            .try_get::<Option<String>, _>("openStackProjectId")
            .map_err(|e| {
                DomainError::Internal(format!(
                    "Could not read OpenStack part openStackProjectId: {e}"
                ))
            })?
            .filter(|s| !s.is_empty());
        let radius = openstack_blast_radius(pool, pid, cid, &part, true)
            .await
            .map_err(|e| {
                DomainError::Internal(format!("Could not read OpenStack blast radius: {e}"))
            })?;
        (radius, owner_project_id)
    };

    let service = build_pg_service(
        pool,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
        state.config.billing_enabled,
    );
    let decision = decide_openstack_notices(
        &service,
        pool,
        pid,
        cid,
        Some(&radius),
        owner_project_id.as_deref(),
    )
    .await
    .map_err(|e| {
        DomainError::Internal(format!("Could not decide OpenStack project notices: {e}"))
    })?;

    let answer = WhoWouldBeToldAnswer {
        summary: describe_blast_radius(&radius),
        is_reach_known: decision.is_reach_known,
        of_no_project: decision.of_no_project,
        told: decision
            .told
            .iter()
            .map(|told| {
                let address = told
                    .notice
                    .email
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| told.notice.webhook_url.as_deref().filter(|s| !s.is_empty()))
                    .unwrap_or("")
                    .to_string();
                WhoWouldBeToldRow {
                    project_id: told.project.project_id.clone(),
                    name: told.project.name.clone(),
                    channel: notice_channel(&told.notice),
                    address,
                    instance_count: told.project.holdings.instance_count,
                    volume_count: told.project.holdings.volume_count,
                    router_count: told.project.holdings.router_count,
                    floating_ip_count: told.project.holdings.floating_ip_count,
                }
            })
            .collect(),
        not_told: count_not_told(&decision.not_told)
            .into_iter()
            .map(|(reason, count)| WhoWouldBeToldNotTold { reason, count })
            .collect(),
    };
    let value = serde_json::to_value(answer).map_err(|e| {
        DomainError::Internal(format!("Could not serialize who-would-be-told answer: {e}"))
    })?;
    Ok(Json(value))
}

async fn openstack_notice_maintenance_covering(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let pool = ctx.pool;
    let pid = ctx.pid;
    let payload = ctx.payload;
    let host_name = body_opt_str(payload, "hostName")
        .ok_or_else(|| DomainError::BadData("hostName is required.".to_string()))?;
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", "title"
           FROM "ScheduledMaintenance"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND ("title" ILIKE $2 OR COALESCE("description", '') ILIKE $2)
           ORDER BY "startsAt" DESC
           LIMIT 20"#,
    )
    .bind(pid)
    .bind(format!("%{host_name}%"))
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    Ok(Json(json!({
        "events": rows.into_iter().map(|(id, title)| json!({ "id": id.to_string(), "title": title })).collect::<Vec<_>>()
    })))
}
