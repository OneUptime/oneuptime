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
    let (project_id, props, _) = auth_project_request(&state, &headers, qp, &body, true).await?;
    assert_server_product_is_on(&state, ProductKey::OpenStack).await?;
    check_dynamic_model_permission(
        "OpenStackProjectNotice",
        &props,
        DatabaseRequestType::Update,
    )?;
    rbac::assert_caller_may_update_row(
        &state,
        "OpenStackProjectNotice",
        &nid,
        &project_id,
        &props,
        "OpenStack project notice not found.",
        "You do not have permission to edit this OpenStack project notice.",
    )
    .await?;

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
        rbac::assert_caller_may_read_row(
            &state,
            "OpenStackCloud",
            &cloud_id.to_string(),
            &project_id,
            &props,
            "OpenStack project notice not found.",
        )
        .await?;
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
    assert_server_product_is_on(&state, ProductKey::OpenStack).await?;
    check_dynamic_model_permission(
        "OpenStackProjectNotice",
        &props,
        DatabaseRequestType::Update,
    )?;

    let incoming_token = body_opt_str(&payload, "previewToken").ok_or_else(|| {
        DomainError::BadData(OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string())
    })?;

    rbac::assert_caller_may_update_row(
        &state,
        "OpenStackProjectNotice",
        &nid,
        &project_id,
        &props,
        "OpenStack project notice not found.",
        "You do not have permission to edit this OpenStack project notice.",
    )
    .await?;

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

        let cloud_id: Uuid = row.try_get("openStackCloudId").map_err(|_| {
            DomainError::ServiceUnavailable("Notice missing openStackCloudId.".to_string())
        })?;
        rbac::assert_caller_may_read_row(
            &state,
            "OpenStackCloud",
            &cloud_id.to_string(),
            &project_id,
            &props,
            "OpenStack project notice not found.",
        )
        .await?;

        let stored_token: Option<String> = row.try_get("previewToken").unwrap_or(None);
        if stored_token.as_deref() != Some(incoming_token) {
            return Err(DomainError::BadData(
                OPENSTACK_NOTICE_PREVIEW_REQUIRED_MESSAGE.to_string(),
            ));
        }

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
    assert_server_product_is_on(&state, ProductKey::OpenStack).await?;
    check_dynamic_model_permission(
        "OpenStackProjectNotice",
        &props,
        DatabaseRequestType::Update,
    )?;
    rbac::assert_caller_may_update_row(
        &state,
        "OpenStackProjectNotice",
        &nid,
        &project_id,
        &props,
        "OpenStack project notice not found.",
        "You do not have permission to edit this OpenStack project notice.",
    )
    .await?;

    if let (Some(pool), Ok(pid), Ok(notice_uuid)) = (
        state.store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(&nid),
    ) {
        let cloud_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "openStackCloudId" FROM "OpenStackProjectNotice"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(notice_uuid)
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not read project notice: {e}"))
        })?;
        let Some(cloud_id) = cloud_id else {
            return Err(DomainError::NotFound(
                "OpenStack project notice not found.".to_string(),
            ));
        };
        rbac::assert_caller_may_read_row(
            &state,
            "OpenStackCloud",
            &cloud_id.to_string(),
            &project_id,
            &props,
            "OpenStack project notice not found.",
        )
        .await?;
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

#[derive(Clone, Copy)]
struct StatusPageServiceSpec {
    service: &'static str,
    api_name: &'static str,
    template_ids: &'static [&'static str],
    check_template_ids: &'static [&'static str],
}

/// Exact port of `OPENSTACK_STATUS_PAGE_SERVICES` (`Types/OpenStack/OpenStackStatusPageService.ts`).
const OPENSTACK_STATUS_PAGE_SERVICES: [StatusPageServiceSpec; 6] = [
    StatusPageServiceSpec {
        service: "Compute",
        api_name: "compute",
        template_ids: &[
            "openstack-compute-api-down",
            "openstack-compute-service-down",
        ],
        check_template_ids: &["openstack-instance-boot-failing"],
    },
    StatusPageServiceSpec {
        service: "Networking",
        api_name: "network",
        template_ids: &["openstack-network-api-down", "openstack-network-agent-down"],
        check_template_ids: &["openstack-floating-ip-unreachable"],
    },
    StatusPageServiceSpec {
        service: "Block Storage",
        api_name: "volume",
        template_ids: &[
            "openstack-block-storage-api-down",
            "openstack-block-storage-service-down",
        ],
        check_template_ids: &["openstack-volume-attach-failing"],
    },
    StatusPageServiceSpec {
        service: "Images",
        api_name: "image",
        template_ids: &["openstack-image-api-down"],
        check_template_ids: &[],
    },
    StatusPageServiceSpec {
        service: "Identity",
        api_name: "identity",
        template_ids: &["openstack-identity-api-down"],
        check_template_ids: &["openstack-token-issue-failing"],
    },
    StatusPageServiceSpec {
        service: "Load Balancing",
        api_name: "load-balancer",
        template_ids: &["openstack-load-balancer-api-down"],
        check_template_ids: &[],
    },
];

fn status_page_template_name(template_id: &str) -> Option<&'static str> {
    match template_id {
        "openstack-compute-api-down" => Some("Compute API Down"),
        "openstack-compute-service-down" => Some("Compute Service Down"),
        "openstack-network-api-down" => Some("Network API Down"),
        "openstack-network-agent-down" => Some("Network Agent Down"),
        "openstack-block-storage-api-down" => Some("Block Storage API Down"),
        "openstack-block-storage-service-down" => Some("Block Storage Service Down"),
        "openstack-image-api-down" => Some("Image API Down"),
        "openstack-identity-api-down" => Some("Identity API Down"),
        "openstack-load-balancer-api-down" => Some("Load Balancers API Down"),
        "openstack-instance-boot-failing" => Some("Instance Boot Failing"),
        "openstack-floating-ip-unreachable" => Some("Floating IP Unreachable"),
        "openstack-volume-attach-failing" => Some("Volume Attach Failing"),
        "openstack-token-issue-failing" => Some("Token Issue Failing"),
        _ => None,
    }
}

fn is_status_page_template_offered(
    template_id: &str,
    is_api_check_on: bool,
    is_lifecycle_check_on: bool,
) -> bool {
    match template_id {
        "openstack-token-issue-failing" => is_api_check_on,
        "openstack-instance-boot-failing"
        | "openstack-floating-ip-unreachable"
        | "openstack-volume-attach-failing" => is_lifecycle_check_on,
        _ => true,
    }
}

struct ExistingStatusPageMonitor {
    id: String,
    name: String,
    template_id: String,
    region_name: Option<String>,
}

fn monitor_steps_array(monitor_steps: Option<&Value>) -> &[Value] {
    let Some(root) = monitor_steps.and_then(Value::as_object) else {
        return &[];
    };
    let inner = root
        .get("value")
        .or_else(|| root.get("data"))
        .and_then(Value::as_object)
        .unwrap_or(root);
    inner
        .get("monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn openstack_monitor_from_step(step: &Value) -> Option<&serde_json::Map<String, Value>> {
    let obj = step.as_object()?;
    let inner = obj
        .get("value")
        .or_else(|| obj.get("data"))
        .and_then(Value::as_object)
        .unwrap_or(obj);
    inner.get("openstackMonitor").and_then(Value::as_object)
}

fn infer_template_id_from_openstack_monitor(
    steps: &[Value],
    cloud_name: &str,
    monitor_name: &str,
) -> Option<&'static str> {
    for step in steps {
        let Some(os_mon) = openstack_monitor_from_step(step) else {
            continue;
        };
        let queries = os_mon
            .get("metricQueries")
            .or_else(|| os_mon.get("queries"))
            .and_then(Value::as_array);
        if let Some(queries) = queries {
            for q in queries {
                let metric = q
                    .get("metricName")
                    .or_else(|| q.get("value").and_then(|v| v.get("metricName")))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let attrs = q
                    .get("attributes")
                    .or_else(|| q.get("value").and_then(|v| v.get("attributes")))
                    .and_then(Value::as_object);
                let matched = match metric {
                    "openstack_check_token_success" => Some("openstack-token-issue-failing"),
                    "openstack_check_lifecycle_phase_success" => {
                        match attrs.and_then(|a| a.get("phase")).and_then(Value::as_str) {
                            Some("boot") => Some("openstack-instance-boot-failing"),
                            Some("volume") => Some("openstack-volume-attach-failing"),
                            Some("floating_ip") => Some("openstack-floating-ip-unreachable"),
                            _ => None,
                        }
                    }
                    "openstack_identity_up" => Some("openstack-identity-api-down"),
                    "openstack_nova_up" => Some("openstack-compute-api-down"),
                    "openstack_nova_agent_state" => Some("openstack-compute-service-down"),
                    "openstack_neutron_up" => Some("openstack-network-api-down"),
                    "openstack_neutron_agent_state" => Some("openstack-network-agent-down"),
                    "openstack_cinder_up" => Some("openstack-block-storage-api-down"),
                    "openstack_cinder_agent_state" => Some("openstack-block-storage-service-down"),
                    "openstack_glance_up" => Some("openstack-image-api-down"),
                    "openstack_loadbalancer_up" => Some("openstack-load-balancer-api-down"),
                    _ => None,
                };
                if matched.is_some() {
                    return matched;
                }
            }
        }
    }

    let prefix = format!("{cloud_name} - ");
    let rest = monitor_name.strip_prefix(&prefix)?;
    for spec in OPENSTACK_STATUS_PAGE_SERVICES {
        for tid in spec
            .template_ids
            .iter()
            .chain(spec.check_template_ids.iter())
        {
            if let Some(tname) = status_page_template_name(tid) {
                if rest == tname || rest.starts_with(&format!("{tname} (")) {
                    return Some(tid);
                }
            }
        }
    }
    None
}

fn parse_existing_status_page_monitor(
    id: Uuid,
    name: &str,
    monitor_steps: Option<&Value>,
    cloud_name: &str,
) -> Option<ExistingStatusPageMonitor> {
    let steps = monitor_steps_array(monitor_steps);
    let mut matched_cloud = false;
    let mut region_name: Option<String> = None;

    for step in steps {
        let Some(os_mon) = openstack_monitor_from_step(step) else {
            continue;
        };
        if let Some(cid_str) = os_mon.get("cloudIdentifier").and_then(Value::as_str) {
            if cid_str != cloud_name {
                return None;
            }
            matched_cloud = true;
        }
        if let Some(filters) = os_mon.get("resourceFilters").and_then(Value::as_object) {
            for (k, v) in filters {
                let truthy = match v {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    Value::String(s) => !s.is_empty(),
                    _ => true,
                };
                if !truthy {
                    continue;
                }
                if k != "regionName" {
                    // Narrowed to a host or project, not a whole-service monitor.
                    return None;
                }
                region_name = v.as_str().map(str::to_string);
            }
        }
    }

    if !matched_cloud && !name.starts_with(&format!("{cloud_name} - ")) {
        return None;
    }
    if region_name.is_none() {
        if let Some(paren_start) = name.rfind(" (") {
            if name.ends_with(')') && paren_start + 2 < name.len() - 1 {
                region_name = Some(name[paren_start + 2..name.len() - 1].to_string());
            }
        }
    }
    let template_id = infer_template_id_from_openstack_monitor(steps, cloud_name, name)?;
    Some(ExistingStatusPageMonitor {
        id: id.to_string(),
        name: name.to_string(),
        template_id: template_id.to_string(),
        region_name,
    })
}

fn plan_status_page_monitor(
    template_id: &str,
    region_name: Option<&str>,
    cloud_name: &str,
    region_count: usize,
    existing: &[ExistingStatusPageMonitor],
) -> Option<Value> {
    let template_name = status_page_template_name(template_id)?;
    let of_template: Vec<&ExistingStatusPageMonitor> = existing
        .iter()
        .filter(|m| m.template_id == template_id)
        .collect();

    if let Some(same_region) = of_template
        .iter()
        .find(|m| m.region_name.as_deref() == region_name)
    {
        return Some(json!({
            "templateId": template_id,
            "name": same_region.name,
            "regionName": region_name,
            "existingMonitorId": same_region.id,
        }));
    }

    let whole_cloud = of_template.iter().find(|m| m.region_name.is_none());
    if let (Some(wc), 1) = (whole_cloud, region_count) {
        return Some(json!({
            "templateId": template_id,
            "name": wc.name,
            "regionName": region_name,
            "existingMonitorId": wc.id,
        }));
    }

    let base_name = format!("{cloud_name} - {template_name}");
    let planned_name = match region_name {
        Some(reg) => format!("{base_name} ({reg})"),
        None => base_name,
    };
    let mut entry = json!({
        "templateId": template_id,
        "name": planned_name,
        "regionName": region_name,
        "existingMonitorId": null,
    });
    if let Some(wc) = whole_cloud {
        if let Some(obj) = entry.as_object_mut() {
            obj.insert(
                "incidentsOpenedBy".to_string(),
                Value::String(wc.name.clone()),
            );
        }
    }
    Some(entry)
}

pub(super) async fn build_openstack_status_page_plan(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id_str: &str,
    project_id: Uuid,
    cloud_id: Uuid,
    cloud_name: &str,
    props: &InteractionProps,
) -> Result<(Value, String), DomainError> {
    let api_rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "regionName", "name"
           FROM "OpenStackResource"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "kind" = 'Api'
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let (is_api_check_on, is_lifecycle_check_on): (bool, bool) = sqlx::query_as(
        r#"SELECT COALESCE("isApiCheckEnabled", false), COALESCE("isLifecycleCheckEnabled", false)
           FROM "OpenStackCloudCheck"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .fetch_optional(pool)
    .await
    .unwrap_or(None)
    .unwrap_or((false, false));

    let visible_monitors =
        rbac::visible_ids_if_permitted(state, "Monitor", project_id_str, props, None, 20_000)
            .await?
            .unwrap_or_default();
    let existing_monitors: Vec<ExistingStatusPageMonitor> = if visible_monitors.is_empty() {
        Vec::new()
    } else {
        let allowed_monitors: Vec<Uuid> = visible_monitors.into_iter().collect();
        let rows: Vec<(Uuid, String, Option<Value>)> = sqlx::query_as(
            r#"SELECT "_id", "name", "monitorSteps"
               FROM "Monitor"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "monitorType" = 'OpenStack'
                 AND COALESCE("disableActiveMonitoring", false) = false
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .bind(&allowed_monitors)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        rows.into_iter()
            .filter_map(|(id, name, steps)| {
                parse_existing_status_page_monitor(id, &name, steps.as_ref(), cloud_name)
            })
            .collect()
    };

    let mut by_region: BTreeMap<String, (Option<String>, BTreeSet<String>)> = BTreeMap::new();
    for (reg_opt, api_opt) in api_rows {
        let normalized_reg = reg_opt
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
        let key = normalized_reg.clone().unwrap_or_default();
        let entry = by_region
            .entry(key)
            .or_insert_with(|| (normalized_reg, BTreeSet::new()));
        if let Some(api_name) = api_opt
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
        {
            entry.1.insert(api_name);
        }
    }

    let region_count = by_region.len();
    let mut groups: Vec<Value> = Vec::new();
    let mut monitors_to_make = 0usize;
    let mut reused_monitor_ids: BTreeSet<String> = BTreeSet::new();

    for (_, (region_name, api_names)) in by_region {
        let mut rows: Vec<Value> = Vec::new();
        for spec in OPENSTACK_STATUS_PAGE_SERVICES {
            if !api_names.contains(spec.api_name) {
                continue;
            }
            let monitors: Vec<Value> = spec
                .template_ids
                .iter()
                .filter(|tid| {
                    is_status_page_template_offered(tid, is_api_check_on, is_lifecycle_check_on)
                })
                .filter_map(|tid| {
                    plan_status_page_monitor(
                        tid,
                        region_name.as_deref(),
                        cloud_name,
                        region_count,
                        &existing_monitors,
                    )
                })
                .collect();
            if monitors.is_empty() {
                continue;
            }
            for mon in &monitors {
                if let Some(eid) = mon.get("existingMonitorId").and_then(Value::as_str) {
                    reused_monitor_ids.insert(eid.to_string());
                } else {
                    monitors_to_make += 1;
                }
            }
            let check_monitors: Vec<Value> = spec
                .check_template_ids
                .iter()
                .filter(|tid| {
                    is_status_page_template_offered(tid, is_api_check_on, is_lifecycle_check_on)
                })
                .filter_map(|tid| {
                    plan_status_page_monitor(
                        tid,
                        region_name.as_deref(),
                        cloud_name,
                        region_count,
                        &existing_monitors,
                    )
                })
                .collect();

            rows.push(json!({
                "service": spec.service,
                "monitors": monitors,
                "checkMonitors": check_monitors,
            }));
        }
        if !rows.is_empty() {
            groups.push(json!({
                "regionName": region_name,
                "name": region_name.as_deref().unwrap_or(cloud_name),
                "rows": rows,
            }));
        }
    }

    let plan = json!({
        "name": format!("{cloud_name} status"),
        "groups": groups,
        "monitorsToMake": monitors_to_make,
        "monitorsReused": reused_monitor_ids.len(),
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
    if is_write {
        assert_server_product_is_on(&state, ProductKey::OpenStack).await?;
    }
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
    let cloud_name = rbac::verify_openstack_cloud_for_caller(
        &state,
        pool,
        &project_id,
        pid,
        cid,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;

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
    let (plan, plan_key) = build_openstack_status_page_plan(
        ctx.state,
        ctx.pool,
        ctx.project_id,
        ctx.pid,
        ctx.cid,
        ctx.cloud_name,
        ctx.props,
    )
    .await?;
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
        build_openstack_status_page_plan(ctx.state, pool, project_id, pid, cid, cloud_name, props)
            .await?;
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
    let (plan, current_plan_key) = build_openstack_status_page_plan(
        ctx.state,
        pool,
        ctx.project_id,
        pid,
        cid,
        cloud_name,
        props,
    )
    .await?;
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
    let visible_maint = rbac::visible_ids_if_permitted(
        ctx.state,
        "ScheduledMaintenance",
        ctx.project_id,
        ctx.props,
        None,
        5_000,
    )
    .await?
    .unwrap_or_default();
    let rows: Vec<(Uuid, String)> = if visible_maint.is_empty() {
        Vec::new()
    } else {
        let allowed_maint: Vec<Uuid> = visible_maint.into_iter().collect();
        sqlx::query_as(
            r#"SELECT "_id", "title"
               FROM "ScheduledMaintenance"
               WHERE "projectId" = $1
                 AND "_id" = ANY($3)
                 AND "deletedAt" IS NULL
                 AND ("title" ILIKE $2 OR COALESCE("description", '') ILIKE $2)
               ORDER BY "startsAt" DESC
               LIMIT 20"#,
        )
        .bind(pid)
        .bind(format!("%{host_name}%"))
        .bind(&allowed_maint)
        .fetch_all(pool)
        .await
        .unwrap_or_default()
    };
    Ok(Json(json!({
        "events": rows.into_iter().map(|(id, title)| json!({ "id": id.to_string(), "title": title })).collect::<Vec<_>>()
    })))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore, OpenStackNoticeRecord};
    use crate::NetworkInventoryStore;
    use axum::http::HeaderValue;
    use ou_base_api::{
        AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
    };
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn auth_headers(
        token: &str,
        project_id: &str,
    ) -> Result<HeaderMap, Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {token}"))?,
        );
        headers.insert(HEADER_PROJECT_ID, HeaderValue::from_str(project_id)?);
        Ok(headers)
    }

    fn make_resolver_and_token(
        project_id: &str,
        user_id: &str,
    ) -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error>> {
        let resolver = Arc::new(InMemoryAuthResolver::new("test-signing-key"));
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
            session_id: Some("sess-1".to_string()),
            is_master_admin: false,
            exp: None,
        })?;
        Ok((resolver, token))
    }

    #[tokio::test]
    async fn coverage_push_in_memory_and_pg_openstack_notices() -> TestResult {
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let cloud_id = Uuid::new_v4();
        let notice_id = Uuid::new_v4();
        let (resolver, token) =
            make_resolver_and_token(&project_id.to_string(), &user_id.to_string())?;
        let headers = auth_headers(&token, &project_id.to_string())?;

        // 1. In-memory store paths
        let mem_store = Arc::new(InMemoryCoreStore::new());
        mem_store
            .upsert_openstack_notice(OpenStackNoticeRecord {
                id: notice_id.to_string(),
                project_id: project_id.to_string(),
                cloud_id: cloud_id.to_string(),
                title: "Tenant A".to_string(),
                enabled: false,
            })
            .await?;
        let mut mem_state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::clone(&resolver) as Arc<dyn AuthResolver>,
            Arc::clone(&mem_store) as Arc<dyn CoreStore>,
        );
        mem_state.cache = Some(Arc::new(LocalCacheBackend::new(1_000)));
        let mem_state = Arc::new(mem_state);

        let Json(prev) = openstack_notice_preview(
            State(Arc::clone(&mem_state)),
            Path(notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let tok = prev["previewToken"].as_str().unwrap_or("").to_string();
        assert!(!tok.is_empty());

        // Wrong token -> BadData, right token -> OK, turn off -> OK
        assert!(openstack_notice_turn_on(
            State(Arc::clone(&mem_state)),
            Path(notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"previewToken": "wrong"}).to_string()),
        )
        .await
        .is_err());
        let _ = openstack_notice_turn_on(
            State(Arc::clone(&mem_state)),
            Path(notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"previewToken": tok}).to_string()),
        )
        .await?;
        let _ = openstack_notice_turn_off(
            State(Arc::clone(&mem_state)),
            Path(notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        // In-memory cloud actions: read returns empty plan, write returns BadData
        let Json(plan_mem) = handle_openstack_notice_cloud_action(
            Arc::clone(&mem_state),
            "status-page-plan",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        assert_eq!(plan_mem["planKey"], "");
        assert!(handle_openstack_notice_cloud_action(
            Arc::clone(&mem_state),
            "make-status-page",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await
        .is_err());

        // 2. Real PostgreSQL paths
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let sfx = project_id.simple().to_string();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'CloudCo', $2, 1)"#)
            .bind(project_id).bind(format!("cc-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'ops@acme.test', 'Ops', $2, 1)"#)
            .bind(user_id).bind(format!("ops-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'ProdCloud', $3, 1)"#)
            .bind(cloud_id).bind(project_id).bind(format!("pc-{sfx}")).execute(&pool).await?;
        // Seed OpenStack resources: Project, Host, Instance, Api
        for (kind, ext_id, name, reg, hyp, os_proj) in [
            (
                "Project",
                "os-proj-1",
                "Billing",
                "RegionOne",
                None,
                Some("os-proj-1"),
            ),
            (
                "Host",
                "compute-01",
                "compute-01",
                "RegionOne",
                Some("compute-01"),
                None,
            ),
            (
                "Instance",
                "inst-1",
                "web-1",
                "RegionOne",
                Some("compute-01"),
                Some("os-proj-1"),
            ),
            (
                "Instance",
                "inst-2",
                "web-2",
                "RegionOne",
                Some("compute-01"),
                Some("os-proj-2"),
            ),
            ("Api", "api-nova", "nova", "RegionOne", None, None),
        ] {
            sqlx::query(
                r#"INSERT INTO "OpenStackResource"
                   ("_id", "projectId", "openStackCloudId", "kind", "externalId", "name",
                    "regionName", "hypervisorName", "openStackProjectId", "lastSeenAt", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(cloud_id)
            .bind(kind)
            .bind(ext_id)
            .bind(name)
            .bind(reg)
            .bind(hyp)
            .bind(os_proj)
            .execute(&pool)
            .await?;
        }
        // Seed notices: email notice + bad-webhook notice + missing-recipient notice
        let pg_notice_id = Uuid::new_v4();
        let bad_hook_notice_id = Uuid::new_v4();
        let empty_notice_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNotice"
               ("_id", "projectId", "openStackCloudId", "openStackProjectId", "email", "isEnabled", "version")
               VALUES ($1, $2, $3, 'os-proj-1', 'tenant@acme.test', FALSE, 1)"#,
        )
        .bind(pg_notice_id).bind(project_id).bind(cloud_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNotice"
               ("_id", "projectId", "openStackCloudId", "openStackProjectId", "webhookUrl", "previewToken", "isEnabled", "version")
               VALUES ($1, $2, $3, 'os-proj-1', 'http://127.0.0.1/hook', 'tok-hook', FALSE, 1)"#,
        )
        .bind(bad_hook_notice_id).bind(project_id).bind(cloud_id).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNotice"
               ("_id", "projectId", "openStackCloudId", "openStackProjectId", "previewToken", "isEnabled", "version")
               VALUES ($1, $2, $3, 'os-proj-missing', 'tok-empty', FALSE, 1)"#,
        )
        .bind(empty_notice_id).bind(project_id).bind(cloud_id).execute(&pool).await?;

        let pg_store = Arc::new(PgCoreStore::new(pool.clone()));
        let pg_state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                encryption_secret: "secret-key-for-openstack-notices-123456".to_string(),
                ..CoreDomainConfig::default()
            },
            Arc::clone(&resolver) as Arc<dyn AuthResolver>,
            pg_store as Arc<dyn CoreStore>,
        ));

        // Preview + turn_on errors (wrong token, missing recipient, SSRF webhook) + valid turn_on + turn_off
        let Json(pg_prev) = openstack_notice_preview(
            State(Arc::clone(&pg_state)),
            Path(pg_notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        let pg_tok = pg_prev["previewToken"].as_str().unwrap_or("").to_string();
        assert_eq!(pg_prev["instanceCount"], 1);
        assert!(openstack_notice_turn_on(
            State(Arc::clone(&pg_state)),
            Path(pg_notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"previewToken": "bad"}).to_string()),
        )
        .await
        .is_err());
        assert!(openstack_notice_turn_on(
            State(Arc::clone(&pg_state)),
            Path(empty_notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"previewToken": "tok-empty"}).to_string()),
        )
        .await
        .is_err());
        assert!(openstack_notice_turn_on(
            State(Arc::clone(&pg_state)),
            Path(bad_hook_notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"previewToken": "tok-hook"}).to_string()),
        )
        .await
        .is_err());
        let _ = openstack_notice_turn_on(
            State(Arc::clone(&pg_state)),
            Path(pg_notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"previewToken": pg_tok}).to_string()),
        )
        .await?;

        // Cloud actions: status-page-plan, make-status-page (stale + valid), make-objectives, project-page-plan, make-project-page, who-would-be-told, maintenance-covering, unsupported
        let Json(sp_plan) = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "status-page-plan",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await?;
        let plan_key = sp_plan["planKey"].as_str().unwrap_or("").to_string();
        assert!(handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "make-status-page",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"planKey": "stale"}).to_string()),
        )
        .await
        .is_err());
        let _ = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "make-status-page",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"planKey": plan_key}).to_string()),
        )
        .await?;
        assert!(handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "make-objectives",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"planKey": "stale"}).to_string()),
        )
        .await
        .is_err());
        let _ = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "make-objectives",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"planKey": plan_key}).to_string()),
        )
        .await?;
        let _ = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "project-page-plan",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"openStackProjectId": "os-proj-1"}).to_string()),
        )
        .await?;
        let _ = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "make-project-page",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"openStackProjectId": "os-proj-1"}).to_string()),
        )
        .await?;

        // who-would-be-told: empty parts, valid parts, missing kind/ext, not-found part, valid Host part
        assert!(handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "who-would-be-told",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"parts": []}).to_string()),
        )
        .await
        .is_err());
        let _ = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "who-would-be-told",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"parts": [{"openStackCloudId": cloud_id.to_string(), "kind": "Hypervisor", "name": "compute-01"}]}).to_string()),
        ).await?;
        assert!(handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "who-would-be-told",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({}).to_string()),
        )
        .await
        .is_err());
        assert!(handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "who-would-be-told",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"kind": "Host", "externalId": "missing"}).to_string()),
        )
        .await
        .is_err());
        let Json(who) = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "who-would-be-told",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"kind": "Host", "externalId": "compute-01"}).to_string()),
        )
        .await?;
        assert!(who["told"].is_array());

        // maintenance-covering + unsupported action + turn_off (valid + missing)
        let _ = handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "maintenance-covering",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::from(json!({"hostName": "compute-01"}).to_string()),
        )
        .await?;
        assert!(handle_openstack_notice_cloud_action(
            Arc::clone(&pg_state),
            "unknown-action",
            cloud_id.to_string(),
            headers.clone(),
            HashMap::new(),
            Bytes::new(),
        )
        .await
        .is_err());
        let _ = openstack_notice_turn_off(
            State(Arc::clone(&pg_state)),
            Path(pg_notice_id.to_string()),
            headers.clone(),
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await?;
        assert!(openstack_notice_turn_off(
            State(Arc::clone(&pg_state)),
            Path(Uuid::new_v4().to_string()),
            headers,
            Query(HashMap::new()),
            Bytes::new(),
        )
        .await
        .is_err());

        Ok(())
    }
}
