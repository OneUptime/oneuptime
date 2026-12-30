//! CloudResourceAPI, CloudConnectionAPI, and ResourceAiAccessAPI routes.

use super::*;

/// What a stream key made, or streaming stopped, changes in a cloud connection: the audit log says
/// who did it and since when, and never what the keys are (`recordStreamChange`).
const STREAM_KEY_COLUMNS: &[&str] = &["streamKeyHashes", "streamKeyCreatedAt"];

/// What turning the reading of an Azure connection's event hubs on changes in it.
const STREAM_READ_COLUMNS: &[&str] = &["streamKeyCreatedAt", "streamState"];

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
        .route("/resource-ai-access/agents", post(project_ai_agents::list))
        .route(
            "/resource-ai-access/status",
            post(ai_access::resource_ai_status),
        )
        .route(
            "/resource-ai-access/test",
            post(ai_access::resource_ai_test),
        )
        .route(
            "/resource-ai-access/reset-agent",
            post(ai_access::resource_ai_reset_agent),
        )
        .route(
            "/resource-ai-access/agent-key",
            post(ai_access_org::resource_ai_agent_key),
        )
        .route(
            "/resource-ai-access/organization",
            post(ai_access_org::resource_ai_organization),
        )
        .route(
            "/resource-ai-access/organization-agent-keys",
            post(ai_access_org::resource_ai_organization_keys),
        )
        .route(
            "/resource-ai-access/organization-keys",
            post(ai_access_org::resource_ai_organization_keys),
        )
        .route(
            "/resource-ai-access/logs",
            post(ai_logs_insights::resource_ai_logs),
        )
        .route(
            "/resource-ai-access/insights",
            post(ai_logs_insights::resource_ai_insights),
        )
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
    let (project_id, props, payload) =
        auth_person_request(&state, &headers, qp, &body, false).await?;
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    if let Some(cid_raw) = payload
        .get("connectionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let cid = parse_uuid(cid_raw, "Invalid connectionId.")?;
        rbac::assert_caller_may_update_row(
            &state,
            "CloudConnection",
            &cid,
            &project_id,
            &props,
            "Cloud connection not found.",
            OPERATE_CLOUD_REFUSED_MESSAGE,
        )
        .await?;
    }
    let ctx = ConnectionTestContext {
        project_id: Some(project_id),
        encryption_secret: Some(state.config.encryption_secret.clone()),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
    };
    let res = state
        .cloud_client
        .test_connection(&ctx, &Value::Object(payload))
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    rbac::assert_caller_may_update_row(
        &state,
        "CloudConnection",
        &cid,
        &project_id,
        &props,
        "Cloud connection not found.",
        OPERATE_CLOUD_REFUSED_MESSAGE,
    )
    .await?;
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    rbac::assert_caller_may_update_row(
        &state,
        "CloudConnection",
        &cid,
        &project_id,
        &props,
        "Cloud connection not found.",
        OPERATE_CLOUD_REFUSED_MESSAGE,
    )
    .await?;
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
    let write = state.store.rotate_cloud_stream_key(
        &project_id,
        &cid,
        &key_hash,
        state.now_ms(),
        push_sa.as_deref(),
    );
    let connection = ("CloudConnection", cid.as_str(), project_id.as_str());
    let outcome = told_to_audit_log(&state, &props, connection, STREAM_KEY_COLUMNS, write).await?;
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    rbac::assert_caller_may_update_row(
        &state,
        "CloudConnection",
        &cid,
        &project_id,
        &props,
        "Cloud connection not found.",
        OPERATE_CLOUD_REFUSED_MESSAGE,
    )
    .await?;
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
    let now = state.now_ms();
    let write =
        state
            .store
            .start_azure_cloud_streaming(&project_id, &cid, host_subscription_id, now);
    let connection = ("CloudConnection", cid.as_str(), project_id.as_str());
    let started_at =
        told_to_audit_log(&state, &props, connection, STREAM_READ_COLUMNS, write).await?;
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
    assert_can_operate_cloud(&props, &project_id)?;
    rbac::assert_caller_may_update_row(
        &state,
        "CloudConnection",
        &cid,
        &project_id,
        &props,
        "Cloud connection not found.",
        OPERATE_CLOUD_REFUSED_MESSAGE,
    )
    .await?;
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
    let write = state.store.stop_cloud_streaming(&project_id, &cid);
    let connection = ("CloudConnection", cid.as_str(), project_id.as_str());
    told_to_audit_log(&state, &props, connection, STREAM_KEY_COLUMNS, write).await?;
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
    assert_can_read_cloud_resource(&props, &project_id)?;
    let ctx = state
        .store
        .get_cloud_resource_metrics_context_as_caller(&project_id, &rid, &props)
        .await?
        .ok_or_else(|| DomainError::BadData(CLOUD_RESOURCE_NOT_FOUND_MESSAGE.to_string()))?;
    let can_edit = assert_can_change_cloud_reads(&props, &project_id).is_ok();
    let answer = crate::cloud_reads::published_metrics::list_published_metrics(
        &state,
        &project_id,
        &ctx,
        can_edit,
    )
    .await?;
    Ok(Json(answer))
}

/// How often a change of a connection's added metrics is made again, each time on what somebody
/// else saved since they were read.
const ADDED_METRICS_TRIES: usize = 5;

/// Saves what `change` makes of the metrics the resource's connection reads beyond its key metrics,
/// with what else it answers. When somebody else saved others since they were read, it is asked
/// again with those.
async fn change_added_metrics<T>(
    state: &CoreDomainState,
    project_id: &str,
    rid: &str,
    props: &InteractionProps,
    change: impl Fn(&CloudResourceMetricsContext) -> Result<(T, Vec<CloudAddedMetric>), DomainError>,
) -> Result<(T, Vec<CloudAddedMetric>), DomainError> {
    for _ in 0..ADDED_METRICS_TRIES {
        let ctx = cloud_metrics_context(state, project_id, rid, props).await?;
        let (answer, metrics) = change(&ctx)?;
        let is_saved = state
            .store
            .save_cloud_connection_added_metrics(
                project_id,
                ctx.connection_id.as_deref(),
                rid,
                &ctx.added_metrics,
                metrics.clone(),
            )
            .await?;
        if is_saved {
            return Ok((answer, metrics));
        }
    }
    Err(DomainError::Conflict(
        "Somebody else is changing what this cloud connection reads. Try again.".to_string(),
    ))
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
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
    let text = |field: &str| {
        let text = payload.get(field).and_then(Value::as_str);
        text.map(str::to_string)
    };
    let (added, next_metrics) = change_added_metrics(&state, &project_id, &rid, &props, |ctx| {
        let input = AddCloudMetricInput {
            name: name.to_string(),
            scope: scope.to_string(),
            namespace: text("namespace"),
            aggregation: text("aggregation"),
            split_by: text("splitBy"),
            grain: text("grain"),
            unit: text("unit"),
            user_id: props.user_id.clone(),
            now_ms: state.now_ms(),
        };
        let metric = build_cloud_added_metric_from_context(ctx, input)?;
        let siblings: Vec<String> = ctx.sibling_resources.iter().map(|s| s.id.clone()).collect();
        add_cloud_added_metric(&ctx.added_metrics, metric, &siblings)
    })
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
    assert_can_change_cloud_reads(&props, &project_id)?;
    let key = payload
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("Say which added metric to remove.".to_string()))?;
    let ((), next_metrics) = change_added_metrics(&state, &project_id, &rid, &props, |ctx| {
        Ok(((), remove_cloud_added_metric(&ctx.added_metrics, key)))
    })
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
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
    let ((), next_metrics) = change_added_metrics(&state, &project_id, &rid, &props, |ctx| {
        let siblings = &ctx.sibling_resources;
        let kept = keep_cloud_added_metric_for(&ctx.added_metrics, key, &selected_ids, siblings)?;
        Ok(((), kept))
    })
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
) -> Result<CloudResourceMetricsContext, DomainError> {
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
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
    assert_server_product_is_on(&state, ProductKey::Cloud).await?;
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
