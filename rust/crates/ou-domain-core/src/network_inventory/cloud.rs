//! CloudResourceAPI, CloudConnectionAPI, and ResourceAiAccessAPI routes.

use super::*;

pub(super) fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route(
            "/cloud-resource/app-platforms-summary",
            post(cloud_app_platforms_summary),
        )
        .route("/cloud-connection/test", post(cloud_connection_test))
        .route(
            "/cloud-connection/{connectionId}/read-now",
            post(cloud_connection_read_now),
        )
        .route(
            "/cloud-connection/{connectionId}/stream-key",
            post(cloud_connection_stream_key),
        )
        .route(
            "/cloud-connection/{connectionId}/start-streaming",
            post(cloud_connection_start_streaming),
        )
        .route(
            "/cloud-connection/{connectionId}/stop-streaming",
            post(cloud_connection_stop_streaming),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/published",
            post(cloud_metrics_published),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/add",
            post(cloud_metrics_add),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/remove",
            post(cloud_metrics_remove),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/keep-for",
            post(cloud_metrics_keep_for),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/readers",
            post(cloud_metrics_readers),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/unreported",
            post(cloud_metrics_unreported),
        )
        .route(
            "/cloud-connection/resource-metrics/{cloudResourceId}/collection",
            post(cloud_metrics_collection),
        )
        .route(
            "/cloud-connection/aws-role-setup",
            get(cloud_aws_role_setup),
        )
        .route(
            "/cloud-connection/app-service-site/{cloudResourceId}/activity",
            get(cloud_app_service_site_activity),
        )
        // ResourceAiAccessAPI
        .route("/resource-ai-access/status", post(resource_ai_status))
        .route("/resource-ai-access/test", post(resource_ai_test))
        .route(
            "/resource-ai-access/reset-agent",
            post(resource_ai_reset_agent),
        )
        .route("/resource-ai-access/agent-key", post(resource_ai_agent_key))
        .route(
            "/resource-ai-access/organization",
            post(resource_ai_organization),
        )
        .route(
            "/resource-ai-access/organization-agent-keys",
            post(resource_ai_organization_keys),
        )
        .route(
            "/resource-ai-access/organization-keys",
            post(resource_ai_organization_keys),
        )
        .route("/resource-ai-access/logs", post(resource_ai_logs))
        .route("/resource-ai-access/insights", post(resource_ai_insights))
}

// ============================================================================
// CloudResourceAPI, CloudConnectionAPI & ResourceAiAccessAPI
// ============================================================================

/// `POST /cloud-resource/app-platforms-summary` (Node's `CloudResourceAPI`): App Platforms at
/// a glance, each table counted as the caller may read it (`app_platforms::summary`). The
/// windows are read first - a request that names one wrongly is refused before anything is -
/// then the caller, who reads a project's records: any principal of the project, a master
/// admin among them, as Node's `assertTenantScoped` and the ORM let them.
pub(super) async fn cloud_app_platforms_summary(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let windows = read_app_platforms_summary_windows(&payload)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload)).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_reads_project_records(&props, &project_id)?;
    Ok(Json(
        app_platforms_summary(&state, &project_id, &props, windows).await?,
    ))
}

pub(super) async fn cloud_connection_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, mut payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    payload.insert("_projectId".to_string(), json!(project_id));
    payload.insert(
        "_encryptionSecret".to_string(),
        json!(state.config.encryption_secret),
    );
    if let Some(ref prev) = state.config.previous_encryption_secret {
        payload.insert("_previousEncryptionSecret".to_string(), json!(prev));
    }
    let res = state
        .cloud_client
        .test_connection(&Value::Object(payload))
        .await?;
    Ok(Json(res))
}

pub(super) async fn cloud_connection_read_now(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let _conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    let res = state.cloud_client.read_now(&project_id, &cid).await?;
    Ok(Json(res))
}

/// Issues and rotates a cloud connection's stream key (`#14158`, `#13942`):
/// AWS and GCP only; returns the plaintext key once (`Cache-Control: no-store`)
/// and persists only its SHA-256 hash with 24-hour grace for up to 3 previous keys.
pub(super) async fn cloud_connection_stream_key(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    let provider = normalize_cloud_provider(&conn.provider);
    if !matches!(provider, Some("aws") | Some("gcp")) {
        return Err(DomainError::BadData(
            STREAMS_WITHOUT_A_KEY_MESSAGE.to_string(),
        ));
    }
    let push_sa = if provider == Some("gcp") {
        Some(extract_gcp_push_service_account(
            &cid,
            conn.config.as_ref(),
        )?)
    } else {
        None
    };
    let (stream_key, key_hash) = generate_cloud_stream_key(&cid);
    let outcome = state
        .store
        .rotate_cloud_stream_key(
            &project_id,
            &cid,
            &key_hash,
            state.now_ms(),
            push_sa.as_deref(),
        )
        .await?;
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "streamKey": stream_key,
            "createdAt": outcome.created_at,
            "previousKeyWorksUntil": outcome.previous_key_works_until,
            "pushServiceAccount": outcome.push_service_account,
        }),
    ))
}

/// Turns on Azure event-hub streaming (`#14158`, `#13942`): Azure connections only,
/// validating `hostSubscriptionId` UUID and preserving existing offsets for the same subscription.
pub(super) async fn cloud_connection_start_streaming(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    if normalize_cloud_provider(&conn.provider) != Some("azure") {
        return Err(DomainError::BadData(
            AZURE_ONLY_STREAMING_MESSAGE.to_string(),
        ));
    }
    let host_subscription_id = payload
        .get("hostSubscriptionId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData(HOST_SUBSCRIPTION_REQUIRED_MESSAGE.to_string()))?;
    let started_at = state
        .store
        .start_azure_cloud_streaming(&project_id, &cid, host_subscription_id, state.now_ms())
        .await?;
    Ok(Json(json!({ "startedAt": started_at })))
}

/// Stops streaming on an AWS, Azure, or GCP connection (`#14158`, `#13942`):
/// clears `streamKeyHashes` & `streamKeyCreatedAt`, keeping Azure `streamState` offsets intact.
pub(super) async fn cloud_connection_stop_streaming(
    State(state): State<Arc<CoreDomainState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let cid = parse_uuid(&connection_id, "Invalid connectionId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let conn = state
        .store
        .get_cloud_connection_as_caller(&project_id, &cid, &props)
        .await?
        .ok_or_else(|| DomainError::NotFound("Cloud connection not found.".to_string()))?;
    if normalize_cloud_provider(&conn.provider).is_none() {
        return Err(DomainError::BadData(
            STREAMS_WITHOUT_A_KEY_MESSAGE.to_string(),
        ));
    }
    state.store.stop_cloud_streaming(&project_id, &cid).await?;
    Ok(Json(json!({ "stopped": true })))
}

pub(super) async fn cloud_metrics_published(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_cloud_resource(&props, &project_id)?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let can_edit = assert_can_change_cloud_reads(&props, &project_id).is_ok();
    let added_for_resource = get_cloud_added_metrics_of_resource(
        &ctx.added_metrics,
        &ctx.resource_type,
        &ctx.resource_id,
    );
    Ok(Json(json!({
        "provider": ctx.provider,
        "resourceType": ctx.resource_type,
        "metrics": [],
        "resourcesOfType": ctx.sibling_resources.len(),
        "readIntervalInMinutes": ctx.read_interval_in_minutes,
        "addedForResource": added_for_resource,
        "canEdit": can_edit,
    })))
}

pub(super) async fn cloud_metrics_add(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Name the metric to add.".to_string()))?;
    let scope = payload
        .get("scope")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "resource" | "type"))
        .ok_or_else(|| {
            DomainError::BadData(
                "Say whether to read the metric for this resource or for every resource of its type."
                    .to_string(),
            )
        })?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let metric = build_cloud_added_metric_from_context(
        &ctx,
        AddCloudMetricInput {
            name: name.to_string(),
            scope: scope.to_string(),
            namespace: payload
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::to_string),
            aggregation: payload
                .get("aggregation")
                .and_then(Value::as_str)
                .map(str::to_string),
            split_by: payload
                .get("splitBy")
                .and_then(Value::as_str)
                .map(str::to_string),
            grain: payload
                .get("grain")
                .and_then(Value::as_str)
                .map(str::to_string),
            unit: payload
                .get("unit")
                .and_then(Value::as_str)
                .map(str::to_string),
            user_id: props.user_id.clone(),
            now_ms: state.now_ms(),
        },
    )?;
    let sibling_ids: Vec<String> = ctx.sibling_resources.iter().map(|s| s.id.clone()).collect();
    let (added, next_metrics) = add_cloud_added_metric(&ctx.added_metrics, metric, &sibling_ids)?;
    state
        .store
        .save_cloud_connection_added_metrics(
            &project_id,
            ctx.connection_id.as_deref(),
            &rid,
            next_metrics.clone(),
        )
        .await?;
    Ok(Json(json!({
        "added": added,
        "addedMetrics": next_metrics,
    })))
}

pub(super) async fn cloud_metrics_remove(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let key = payload
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("Say which added metric to remove.".to_string()))?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let next_metrics = remove_cloud_added_metric(&ctx.added_metrics, key);
    state
        .store
        .save_cloud_connection_added_metrics(
            &project_id,
            ctx.connection_id.as_deref(),
            &rid,
            next_metrics.clone(),
        )
        .await?;
    Ok(Json(json!({ "addedMetrics": next_metrics })))
}

pub(super) async fn cloud_metrics_keep_for(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, true).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let key = payload
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("Say which added metric to keep.".to_string()))?;
    let ids_arr = payload
        .get("cloudResourceIds")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData("Say which resources to keep the metric for.".to_string())
        })?;
    let selected_ids: Vec<String> = ids_arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let next_metrics = keep_cloud_added_metric_for(
        &ctx.added_metrics,
        key,
        &selected_ids,
        &ctx.sibling_resources,
    )?;
    state
        .store
        .save_cloud_connection_added_metrics(
            &project_id,
            ctx.connection_id.as_deref(),
            &rid,
            next_metrics.clone(),
        )
        .await?;
    Ok(Json(json!({ "addedMetrics": next_metrics })))
}

/// The cloud resource a resource-metrics route is for, as the caller may read it
/// (`CloudResourceMetrics.loadTarget`).
pub(super) async fn cloud_metrics_context(
    state: &CoreDomainState,
    project_id: &str,
    rid: &str,
    props: &InteractionProps,
) -> Result<crate::cloud_parity::CloudResourceMetricsContext, DomainError> {
    state
        .store
        .get_cloud_resource_metrics_context_as_caller(project_id, rid, props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))
}

/// What reads one of the additions that apply to the resource, by its key (`readersOf`, #9807):
/// monitors, dashboard widgets, Metric SLOs, metric recording rules (and what reads their output
/// metrics down the chain), plus `keepFor` for type-wide additions. Named only where the caller
/// may read them; counted where they may not.
pub(super) async fn cloud_metrics_readers(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let key = payload
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| {
            DomainError::BadData("Say which added metric to look up what reads.".to_string())
        })?;
    let readers = state
        .store
        .find_cloud_added_metric_readers_as_caller(
            &project_id,
            &rid,
            key,
            &props,
            state.records.clone(),
            state.config.billing_enabled,
        )
        .await?;
    let value = serde_json::to_value(readers)
        .map_err(|err| DomainError::Internal(format!("serializing added metric readers: {err}")))?;
    Ok(Json(value))
}

/// When each key metric the resource did not report last did, and why (`explainUnreported`,
/// #9569): for whoever may read the resource.
pub(super) async fn cloud_metrics_unreported(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_cloud_resource(&props, &project_id)?;
    let raw_keys = payload
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData("Name the key metrics to explain, by their keys.".to_string())
        })?;
    let keys: Vec<String> = raw_keys
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    cloud_metrics_context(&state, &project_id, &rid, &props).await?;
    let target = state
        .store
        .get_cloud_resource_unreported_target(&project_id, &rid)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let metrics = crate::cloud_reads::unreported::explain_unreported(
        state.clickhouse.as_deref(),
        pid,
        &target,
        &keys,
        Utc::now(),
    )
    .await
    .map_err(|err| match err {
        ClickHouseError::Timeout(msg) => DomainError::QueryTimeout(msg),
        other => DomainError::Internal(format!(
            "Failed reading metric history from ClickHouse: {other}"
        )),
    })?;
    Ok(Json(json!({ "metrics": metrics })))
}

/// How the resource's metrics were collected (`collectionOf`, #10291) - for whoever may read the
/// resource, as Node's: none where its reads keep nothing to say.
pub(super) async fn cloud_metrics_collection(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, _) = auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_can_read_cloud_resource(&props, &project_id)?;
    cloud_metrics_context(&state, &project_id, &rid, &props).await?;
    let collection = state
        .store
        .get_cloud_resource_collection_target(&project_id, &rid)
        .await?
        .and_then(|target| crate::cloud_reads::collection::get_collection(&target));
    Ok(Json(json!({ "collection": collection })))
}

/// What the form needs to show the IAM role command for a project
/// (`AwsServerIdentity.getRoleSetup`): the project's external id, and - when this OneUptime
/// has an AWS identity of its own that AWS takes - the principal the role must trust. An
/// installation with none connects AWS with an access key.
pub(super) async fn cloud_aws_role_setup(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    let external_id = crate::cloud_savings::aws::external_id_for_project(&project_id);
    let identity = match &state.clouds {
        Some(clouds) => clouds.aws_server_identity().await,
        None => None,
    };
    Ok(Json(match identity {
        Some(identity) => json!({
            "isAvailable": true,
            "trustedPrincipalArn": identity.trusted_principal_arn(),
            "externalId": external_id,
        }),
        None => json!({ "isAvailable": false, "externalId": external_id }),
    }))
}

/// `GET /cloud-connection/app-service-site/:cloudResourceId/activity` (Node's
/// `CloudConnectionAPI`): an Azure App Service app's instances, deployments and image, asked
/// of Azure now through the site's connection, for a person of the project who may read the
/// site (`app_platforms::app_service_activity`).
pub(super) async fn cloud_app_service_site_activity(
    State(state): State<Arc<CoreDomainState>>,
    Path(rid_raw): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let rid = parse_uuid(&rid_raw, "Invalid cloudResourceId.")?;
    let (project_id, props, _) =
        auth_person_request(&state, &headers, qp, &Bytes::new(), false).await?;
    assert_can_read_cloud_resource(&props, &project_id)?;
    Ok(Json(
        read_app_service_site_activity(&state, &project_id, &rid, &props).await?,
    ))
}

pub(super) fn extract_resource_ai_target(
    payload: &serde_json::Map<String, Value>,
) -> Result<(String, String), DomainError> {
    let resource_type = payload
        .get("resourceType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("resourceType is required.".to_string()))?
        .to_ascii_lowercase();
    let resource_id = parse_uuid(
        payload
            .get("resourceId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData("resourceId is required.".to_string()))?,
        "Invalid resourceId.",
    )?;
    Ok((resource_type, resource_id))
}

pub(super) async fn resource_ai_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let resource_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        let normalized_type = rtype.replace(['-', '_'], "");
        let alive_cutoff = Utc::now() - chrono::Duration::minutes(AI_AGENT_ONLINE_WINDOW_MINUTES);
        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt",
                      "lastRegisteredAt", "lastRefusedRegistrationAt",
                      "lastRefusedRegistrationReason", "posture"
               FROM "ResourceAiAgent"
               WHERE "projectId" = $1
                 AND "resourceId" = $2
                 AND ($3 = '' OR LOWER(REPLACE(REPLACE("resourceType", '-', ''), '_', '')) = $3)
                 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(resource_uuid)
        .bind(&normalized_type)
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
            "resourceType": rtype,
            "resourceId": rid,
            "connected": online,
            "status": status,
            "agentVersion": agent_version,
            "posture": posture,
            "gaps": gaps,
            "lastAliveAt": last_alive.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRegisteredAt": last_registered.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationAt": refused_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
            "lastRefusedRegistrationReason": refused_reason,
            "agentKeyHint": Value::Null,
        })));
    }
    let agent = state
        .store
        .get_resource_ai_agent(&project_id, &rtype, &rid)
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
        "resourceType": rtype,
        "resourceId": rid,
        "connected": connected,
        "status": status,
        "agentVersion": Value::Null,
        "posture": Value::Null,
        "gaps": build_ai_agent_gaps(registered, connected, None, None),
        "agentKeyHint": agent.as_ref().and_then(|a| a.agent_key_hint.clone()),
    })))
}

pub(super) async fn resource_ai_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Update,
    )
    .await?;
    let results = state
        .cloud_client
        .run_ai_access_test(&project_id, &rtype, &rid)
        .await?;
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "results": results,
    })))
}

pub(super) async fn resource_ai_reset_agent(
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
        "Only Project Owners or Admins can reset a Resource AI agent.",
    )?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let mut agent = state
        .store
        .get_resource_ai_agent(&project_id, &rtype, &rid)
        .await?
        .unwrap_or(ResourceAiAgentRecord {
            project_id: project_id.clone(),
            resource_type: rtype.clone(),
            resource_id: rid.clone(),
            connected: false,
            agent_key_hash: None,
            agent_key_hint: None,
            reset_count: 0,
        });
    agent.connected = false;
    agent.agent_key_hash = None;
    agent.agent_key_hint = None;
    agent.reset_count = agent.reset_count.saturating_add(1);
    state.store.upsert_resource_ai_agent(agent.clone()).await?;
    if let Some(pool) = state.store.pg_pool() {
        if let (Ok(pid), Ok(aid)) = (Uuid::parse_str(&project_id), Uuid::parse_str(&rid)) {
            let revoked = json!({
                "current": Value::Null,
                "pending": [],
                "isOwnKeyRequired": true,
                "revokedAt": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            });
            let _ = sqlx::query(
                r#"UPDATE "CloudAccount"
                   SET "aiAgentKeys" = $3,
                       "aiAgentResetAt" = now(),
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(aid)
            .bind(pid)
            .bind(revoked)
            .execute(pool)
            .await;
        }
    }
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "reset": true,
        "resetCount": agent.reset_count,
    })))
}

/// Issues and persists a per-account `ouca_<account_uuid>_<64_hex>` Cloud AI agent key
/// into `CloudAccount.aiAgentKeys` (storing only its SHA-256 digest and returning the
/// plaintext once with `Cache-Control: no-store`). Explicitly refuses when no PG-backed
/// CloudAccount store is configured instead of silently dropping the key.
pub(super) async fn resource_ai_agent_key(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    // A signed-in user only, as Node's `getLoggedInProps`: never an API key.
    assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can issue a Cloud AI agent key.",
    )?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(
            AGENT_KEY_NOT_SERVED_MESSAGE.to_string(),
        ));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let aid = Uuid::parse_str(&rid)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
    let (agent_key, key_hash) = mint_cloud_ai_agent_key(&rid);
    let persisted =
        persist_cloud_account_agent_key(pool, pid, aid, &key_hash, props.user_id.as_deref())
            .await?;
    if !persisted {
        return Err(DomainError::NotFound(
            "Cloud account not found in this project.".to_string(),
        ));
    }
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "resourceType": rtype,
            "resourceId": rid,
            "agentKey": agent_key,
            "agentKeyHint": secret_hint(&agent_key),
        }),
    ))
}

pub(super) async fn resource_ai_organization(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    let mut accounts = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let target_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        if let Ok(rows) = sqlx::query(
            r#"SELECT "_id", "name", "provider", "accountId", "providerAccountName",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "CloudAccount"
               WHERE "projectId" = $1
                 AND ("_id" = $2 OR "cloudConnectionId" = $2)
                 AND "deletedAt" IS NULL
               ORDER BY "name" ASC, "_id" ASC"#,
        )
        .bind(pid)
        .bind(target_uuid)
        .fetch_all(pool)
        .await
        {
            for row in rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                let name: Option<String> = row.try_get("name").unwrap_or(None);
                let provider: Option<String> = row.try_get("provider").unwrap_or(None);
                let provider_acct_id: Option<String> = row.try_get("accountId").unwrap_or(None);
                let provider_acct_name: Option<String> =
                    row.try_get("providerAccountName").unwrap_or(None);
                let verified_at: Option<DateTime<Utc>> =
                    row.try_get("aiAccessLastVerifiedAt").unwrap_or(None);
                let last_err: Option<String> = row.try_get("aiAccessLastError").unwrap_or(None);
                accounts.push(json!({
                    "_id": id.to_string(),
                    "accountId": id.to_string(),
                    "providerAccountId": provider_acct_id,
                    "name": name.or(provider_acct_name),
                    "provider": provider,
                    "aiAccessLastVerifiedAt": verified_at.map(|t| t.to_rfc3339_opts(SecondsFormat::Millis, true)),
                    "aiAccessLastError": last_err,
                }));
            }
        }
    }
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "accounts": accounts,
    })))
}

pub(super) async fn resource_ai_organization_keys(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, true).await?;
    // A signed-in user only, as Node's `getLoggedInProps`: never an API key.
    assert_authenticated_user(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can generate organization AI agent keys.",
    )?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(
            AGENT_KEY_NOT_SERVED_MESSAGE.to_string(),
        ));
    };
    let pid = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let target_uuid = Uuid::parse_str(&rid)
        .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
    let account_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "CloudAccount"
           WHERE "projectId" = $1
             AND ("_id" = $2 OR "cloudConnectionId" = $2)
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC, "_id" ASC"#,
    )
    .bind(pid)
    .bind(target_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;
    if account_ids.is_empty() {
        return Err(DomainError::NotFound(
            "No cloud accounts found for this organization.".to_string(),
        ));
    }
    let mut keys = Vec::with_capacity(account_ids.len());
    for acct_id in account_ids {
        let acct_str = acct_id.to_string();
        let (agent_key, key_hash) = mint_cloud_ai_agent_key(&acct_str);
        if persist_cloud_account_agent_key(pool, pid, acct_id, &key_hash, props.user_id.as_deref())
            .await?
        {
            keys.push(json!({
                "accountId": acct_str,
                "agentKey": agent_key,
                "agentKeyHint": secret_hint(&agent_key),
            }));
        }
    }
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "resourceType": rtype,
            "resourceId": rid,
            "keys": keys,
        }),
    ))
}

pub(super) async fn resource_ai_logs(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    let (investigations, fixes) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let resource_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        query_ai_logs_for_target(pool, pid, None, Some(&rtype), Some(resource_uuid)).await?
    } else {
        (Vec::new(), Vec::new())
    };
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "investigations": investigations,
        "fixes": fixes,
    })))
}

pub(super) async fn resource_ai_insights(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, payload) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let (rtype, rid) = extract_resource_ai_target(&payload)?;
    assert_can_reach_resource(
        &state,
        &rtype,
        &rid,
        &project_id,
        &props,
        DatabaseRequestType::Read,
    )
    .await?;
    let insights = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let resource_uuid = Uuid::parse_str(&rid)
            .map_err(|_| DomainError::BadData("Invalid resourceId.".to_string()))?;
        query_ai_insights_for_target(pool, pid, None, Some(&rtype), Some(resource_uuid)).await?
    } else {
        Vec::new()
    };
    Ok(Json(json!({
        "resourceType": rtype,
        "resourceId": rid,
        "insights": insights,
    })))
}
