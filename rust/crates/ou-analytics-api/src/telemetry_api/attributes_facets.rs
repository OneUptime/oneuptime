//! Telemetry attributes, attribute values (with `DashboardResourceScope` filtering),
//! virtual resource facets (`ResourceFacetCatalog`), parallel facets, and attribute handlers.

use super::*;

// ============================================================================
// Resource Facet Catalog (`ResourceFacetCatalog.ts`, `PrimaryEntityTypeCondition.ts`)
// ============================================================================

/// Canonical catalog order of virtual non-Service resource facet keys
/// (`ResourceFacetCatalog.ts:RESOURCE_FACET_CATALOG_KEYS`).
pub(super) const RESOURCE_FACET_CATALOG_KEYS: &[&str] = &[
    "hostId",
    "dockerHostId",
    "podmanHostId",
    "kubernetesClusterId",
    "dockerSwarmClusterId",
    "proxmoxClusterId",
    "openStackCloudId",
    "vmwareVCenterId",
    "xcpNgPoolId",
    "cephClusterId",
    "storageArrayId",
    "serverlessFunctionId",
    "cloudResourceId",
    "rumApplicationId",
    "iotFleetId",
    "databaseServerId",
];

/// Normalizes pre-rename legacy facet aliases (`serviceId` -> `primaryEntityId`).
pub(super) fn normalize_facet_key(key: &str) -> &str {
    match key {
        "serviceId" => "primaryEntityId",
        other => other,
    }
}

/// Maps a virtual resource facet key to its `primaryEntityType` (`ServiceType`)
/// discriminator stored in ClickHouse (`ResourceFacetCatalog.ts` + aliases).
pub(super) fn resource_facet_service_type(key: &str) -> Option<&'static str> {
    match key {
        "hostId" => Some("Host"),
        "dockerHostId" => Some("DockerHost"),
        "podmanHostId" => Some("PodmanHost"),
        "kubernetesClusterId" => Some("KubernetesCluster"),
        "dockerSwarmClusterId" => Some("DockerSwarmCluster"),
        "proxmoxClusterId" => Some("ProxmoxCluster"),
        "openStackCloudId" => Some("OpenStackCloud"),
        "vmwareVCenterId" => Some("VMwareVCenter"),
        "xcpNgPoolId" => Some("XcpNgPool"),
        "cephClusterId" => Some("CephCluster"),
        "storageArrayId" => Some("StorageArray"),
        "serverlessFunctionId" | "serverlessResourceId" => Some("ServerlessFunction"),
        "cloudResourceId" => Some("CloudResource"),
        "rumApplicationId" => Some("RealUserMonitor"),
        "iotFleetId" => Some("IoTDevice"),
        "databaseServerId" => Some("DatabaseServer"),
        "networkDeviceId" => Some("NetworkDevice"),
        "monitorId" => Some("Monitor"),
        "messageQueueId" => Some("MessageQueue"),
        _ => None,
    }
}

/// Appends the skip-index-friendly `primaryEntityType` equality predicate for one
/// resource type (`PrimaryEntityTypeCondition.ts:primaryEntityTypeIs`, #12641).
pub(super) fn append_primary_entity_type_is(
    stmt: &mut Statement,
    service_type: &str,
    is_mutable_metric: bool,
) {
    if is_mutable_metric {
        stmt.push_sql(" AND primaryEntityType = ");
    } else {
        stmt.push_sql(" AND assumeNotNull(primaryEntityType) = ");
    }
    stmt.push_text_param(service_type, ParamOptions::plain());
}

/// Constrains the canonical Services facet / `primaryEntityId` dimension to rows
/// belonging to a Service (`OpenTelemetry`, legacy `""` / `NULL`, or `"Service"`),
/// keeping infrastructure/cloud/database entity UUIDs out of the Services facet.
pub(super) fn append_primary_entity_type_is_service(stmt: &mut Statement, is_mutable_metric: bool) {
    if is_mutable_metric {
        stmt.push_sql(" AND primaryEntityType IN ('', 'OpenTelemetry', 'Service')");
    } else {
        stmt.push_sql(" AND assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry', 'Service')");
    }
}

/// Builds a default facet key vector combining signal-specific prefix/suffix keys
/// with all `RESOURCE_FACET_CATALOG_KEYS`.
pub(super) fn build_default_facet_keys(prefix: &[&str], suffix: &[&str]) -> Vec<String> {
    let mut out =
        Vec::with_capacity(prefix.len() + RESOURCE_FACET_CATALOG_KEYS.len() + suffix.len());
    for k in prefix {
        out.push((*k).to_string());
    }
    for k in RESOURCE_FACET_CATALOG_KEYS {
        out.push((*k).to_string());
    }
    for k in suffix {
        out.push((*k).to_string());
    }
    out
}

// ============================================================================
// Dashboard Resource Scope (`DashboardResourceScope.ts` & `HostResource.ts`)
// ============================================================================

/// Maximum UTF-8 length of a suggested attribute value (`AttributeSuggestionLimits.ts`).
const MAX_SUGGESTED_ATTRIBUTE_VALUE_LENGTH: usize = 1000;

/// Exact BadData error message when an unknown `resourceScope` is sent (`TelemetryAPI.ts:857`).
const UNKNOWN_RESOURCE_SCOPE_ERROR: &str = "This variable's Resource Type is not one OneUptime knows. Choose its Resource Type again in the dashboard's Variables.";

/// Resource attributes whose presence rules a row out of `DashboardResourceScope::Host`
/// (`HostResource.ts:NOT_A_HOST_RESOURCE_ATTRIBUTE_KEYS`, stored under `resource.<key>`).
const NOT_A_HOST_STORED_ATTRIBUTES: &[&str] = &[
    "resource.k8s.cluster.name",
    "resource.k8s.namespace.name",
    "resource.k8s.node.name",
    "resource.k8s.node.uid",
    "resource.k8s.pod.name",
    "resource.k8s.pod.uid",
    "resource.k8s.deployment.name",
    "resource.container.runtime",
    "resource.container.id",
    "resource.telemetry.sdk.name",
    "resource.telemetry.sdk.language",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DashboardResourceScopeSpec {
    identity_attribute_key: &'static str,
    excluded_attribute_keys: &'static [&'static str],
}

fn parse_dashboard_resource_scope(
    raw: Option<&Value>,
) -> Result<Option<DashboardResourceScopeSpec>, AnalyticsApiError> {
    let Some(val) = raw else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(name) = val.as_str() else {
        return Err(AnalyticsApiError::BadData(
            UNKNOWN_RESOURCE_SCOPE_ERROR.into(),
        ));
    };
    let spec = match name {
        "KubernetesCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.k8s.cluster.name",
            excluded_attribute_keys: &[],
        },
        "Host" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.host.name",
            excluded_attribute_keys: NOT_A_HOST_STORED_ATTRIBUTES,
        },
        "DockerSwarmCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.docker.swarm.cluster.name",
            excluded_attribute_keys: &[],
        },
        "ProxmoxCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.proxmox.cluster.name",
            excluded_attribute_keys: &[],
        },
        "OpenStackCloud" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.openstack.cloud.name",
            excluded_attribute_keys: &[],
        },
        "VMwareVCenter" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.vmware.vcenter.name",
            excluded_attribute_keys: &[],
        },
        "XcpNgPool" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.xcp_ng.pool.id",
            excluded_attribute_keys: &[],
        },
        "CephCluster" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.ceph.cluster.name",
            excluded_attribute_keys: &[],
        },
        "StorageArray" => DashboardResourceScopeSpec {
            identity_attribute_key: "resource.storage.array.name",
            excluded_attribute_keys: &[],
        },
        _ => {
            return Err(AnalyticsApiError::BadData(
                UNKNOWN_RESOURCE_SCOPE_ERROR.into(),
            ));
        }
    };
    Ok(Some(spec))
}

fn append_dashboard_resource_scope_filter(
    stmt: &mut Statement,
    scope: Option<DashboardResourceScopeSpec>,
) {
    let Some(spec) = scope else {
        return;
    };
    stmt.push_sql(" AND attributes[");
    stmt.push_text_param(spec.identity_attribute_key, ParamOptions::plain());
    stmt.push_sql("] != ''");
    for excluded in spec.excluded_attribute_keys {
        stmt.push_sql(" AND attributes[");
        stmt.push_text_param(excluded, ParamOptions::plain());
        stmt.push_sql("] = ''");
    }
}

// ============================================================================
// Attributes & Attribute Values (`searchText`, `metricName`, `resourceScope`, `MutableMetricItem`)
// ============================================================================

pub(super) async fn run_signal_attributes(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req =
        prepare_signal_request_with_default_hours(&state, &headers, raw_body, sig, 24).await?;
    let metric_name = (sig.table == SIG_METRIC.table)
        .then(|| {
            req.body
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .flatten();

    let mut stmt = Statement::new();
    if let Some(mname) = metric_name.filter(|n| is_mutable_metric_name(n)) {
        stmt.push_sql(
            "SELECT DISTINCT arrayJoin(attributeKeys) AS attributeKey FROM (\
             SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(time, version) AS time, \
               argMax(attributeKeys, version) AS attributeKeys, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, req.project_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(mname, ParamOptions::plain());
        req.service_filter
            .append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
        );
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
        stmt.push_sql(" ORDER BY attributeKey ASC LIMIT 1000");
    } else {
        stmt.push_sql("SELECT DISTINCT arrayJoin(attributeKeys) AS attributeKey FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, &req)?;
        if let Some(mname) = metric_name {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(mname, ParamOptions::plain());
        }
        stmt.push_sql(" ORDER BY attributeKey ASC LIMIT 1000");
    }

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let attributes: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("attributeKey")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    Ok((StatusCode::OK, Json(json!({ "attributes": attributes }))).into_response())
}

pub(super) async fn run_signal_attribute_values(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
) -> Result<Response, AnalyticsApiError> {
    let req =
        prepare_signal_request_with_default_hours(&state, &headers, raw_body, sig, 24).await?;
    let attr_key = req
        .body
        .get("attributeKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnalyticsApiError::BadData("attributeKey is required".into()))?
        .to_string();
    validate_attribute_key(&attr_key)?;

    let resource_scope = parse_dashboard_resource_scope(req.body.get("resourceScope"))?;
    if req.start > req.end {
        return Err(AnalyticsApiError::BadData(
            "startTime must not be after endTime".into(),
        ));
    }

    let search_text = req
        .body
        .get("searchText")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let metric_name = (sig.table == SIG_METRIC.table)
        .then(|| {
            req.body
                .get("metricName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        })
        .flatten();

    let mut stmt = Statement::new();
    if let Some(mname) = metric_name.as_ref().filter(|n| is_mutable_metric_name(n)) {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(
            "] AS attributeValue FROM (\
             SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
               argMax(time, version) AS time, \
               argMax(attributes, version) AS attributes, \
               argMax(retentionDate, version) AS retentionDate, \
               argMax(isDeleted, version) AS isDeleted FROM ",
        );
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".MutableMetricItem WHERE projectId = ");
        stmt.push_param(ChParamType::String, req.project_id.clone());
        stmt.push_sql(" AND name = ");
        stmt.push_text_param(mname, ParamOptions::plain());
        req.service_filter
            .append_to_statement(&mut stmt, "primaryEntityId");
        stmt.push_sql(
            " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
             ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
        );
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
        append_dashboard_resource_scope_filter(&mut stmt, resource_scope);
        stmt.push_sql(" AND mapContains(attributes, ");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(") AND attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] != '' AND lengthUTF8(attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(&format!("]) <= {MAX_SUGGESTED_ATTRIBUTE_VALUE_LENGTH}"));
        if let Some(ref search) = search_text {
            stmt.push_sql(" AND ");
            append_attr_ilike_with_hashed(
                &mut stmt,
                &attr_key,
                search,
                req.hashed_addresses.as_ref(),
            );
        }
        stmt.push_sql(" ORDER BY attributeValue ASC LIMIT 100");
    } else {
        stmt.push_sql("SELECT DISTINCT attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] AS attributeValue FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".");
        stmt.push_identifier(sig.table);
        append_common_where(&mut stmt, sig, &req)?;
        if let Some(ref mname) = metric_name {
            stmt.push_sql(" AND name = ");
            stmt.push_text_param(mname, ParamOptions::plain());
        }
        append_dashboard_resource_scope_filter(&mut stmt, resource_scope);
        stmt.push_sql(" AND ");
        stmt.append(&rows_with_attribute(&attr_key));
        stmt.push_sql(" AND attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql("] != '' AND lengthUTF8(attributes[");
        stmt.push_text_param(&attr_key, ParamOptions::plain());
        stmt.push_sql(&format!("]) <= {MAX_SUGGESTED_ATTRIBUTE_VALUE_LENGTH}"));
        if let Some(ref search) = search_text {
            stmt.push_sql(" AND ");
            append_attr_ilike_with_hashed(
                &mut stmt,
                &attr_key,
                search,
                req.hashed_addresses.as_ref(),
            );
        }
        stmt.push_sql(" ORDER BY attributeValue ASC LIMIT 100");
    }

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::suggestion())
        .await?;
    let mut values: Vec<String> = rows
        .iter()
        .filter_map(|r| {
            r.get("attributeValue")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    values.sort();
    values.dedup();
    Ok((StatusCode::OK, Json(json!({ "values": values }))).into_response())
}

// ============================================================================
// Parallel Facets (`timedOutFacets` + `facetSearchText` + Full Signal Filters)
// ============================================================================

/// Maximum facet keys accepted in one parallel `/telemetry/*/facets` request.
const MAX_FACET_KEYS_PER_REQUEST: usize = 64;

fn is_hashed_text_column(sig: SignalSpec, col: &str) -> bool {
    match sig.table {
        "LogItemV3" => col == "body",
        "SpanItemV3" => matches!(col, "name" | "statusMessage"),
        "ExceptionItemV3" => matches!(col, "message" | "stackTrace"),
        _ => false,
    }
}

pub(super) async fn run_signal_facets(
    state: Arc<AnalyticsApiState>,
    headers: RequestCaller,
    raw_body: Value,
    sig: SignalSpec,
    default_facet_keys: &[String],
    default_hours: i64,
) -> Result<Response, AnalyticsApiError> {
    let req =
        prepare_signal_request_with_default_hours(&state, &headers, raw_body, sig, default_hours)
            .await?;
    let mut seen = HashSet::new();
    let keys: Vec<String> = extract_opt_string_vec(&req.body, "facetKeys")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default_facet_keys.to_vec())
        .into_iter()
        .filter(|key| seen.insert(key.clone()))
        .take(MAX_FACET_KEYS_PER_REQUEST)
        .collect();
    let limit = req
        .body
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(500)
        .clamp(1, 500);
    let facet_search_map = req
        .body
        .get("facetSearchText")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let search_in = |key: &str| {
        facet_search_map
            .get(key)
            .or_else(|| facet_search_map.get(normalize_facet_key(key)))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|search| !search.is_empty())
    };

    // The resources come from Postgres, before any row is counted: one that sent nothing is
    // listed too, and a kind the project has none of costs no read of ClickHouse.
    let mut listed = match state.pg_pool().or_else(|| headers.pg_pool()) {
        Some(pool) => {
            let asked: Vec<AskedFacet<'_>> = keys
                .iter()
                .map(|key| AskedFacet {
                    key,
                    search: search_in(key),
                })
                .collect();
            list_resources(pool, &req.project_id, &req.scope, &asked, limit).await?
        }
        None => HashMap::new(),
    };

    let metric_names = extract_opt_string_vec(&req.body, "metricNames").unwrap_or_default();
    let use_mutable_metrics =
        sig.table == SIG_METRIC.table && all_mutable_metric_names(&metric_names);

    let table_desc = find_ch_table(sig.table);
    let mut compiled_queries: Vec<(String, Statement)> = Vec::new();
    for raw_key in &keys {
        let norm_key = normalize_facet_key(raw_key);
        let resource_type = resource_facet_service_type(norm_key);
        let is_resource = resource_type.is_some();
        let resources = listed.get(raw_key);
        if resources.is_some_and(Vec::is_empty) {
            continue;
        }
        let is_column = !is_resource
            && table_desc.is_some_and(|t| t.find_column(norm_key).is_some())
            && bare_identifier(norm_key).is_ok();
        if !is_resource && !is_column {
            validate_attribute_key(norm_key)?;
        }

        let mut stmt = Statement::new();
        if use_mutable_metrics {
            if is_resource {
                stmt.push_sql("SELECT toString(primaryEntityId) AS value, count() AS count FROM (");
            } else if is_column {
                stmt.push_sql(&format!(
                    "SELECT toString({norm_key}) AS value, count() AS count FROM ("
                ));
            } else {
                stmt.push_sql("SELECT attributes[");
                stmt.push_text_param(norm_key, ParamOptions::plain());
                stmt.push_sql("] AS value, count() AS count FROM (");
            }
            stmt.push_sql(
                "SELECT projectId, name, primaryEntityId, primaryEntityType, metricPointId, \
                 argMax(time, version) AS time, \
                 argMax(attributes, version) AS attributes, \
                 argMax(attributeKeys, version) AS attributeKeys, \
                 argMax(metricPointType, version) AS metricPointType, \
                 argMax(retentionDate, version) AS retentionDate, \
                 argMax(isDeleted, version) AS isDeleted FROM ",
            );
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".MutableMetricItem WHERE projectId = ");
            stmt.push_param(ChParamType::String, req.project_id.clone());
            stmt.push_sql(" AND name IN ");
            stmt.push_text_array_param(&metric_names, ParamOptions::plain());
            req.service_filter
                .append_to_statement(&mut stmt, "primaryEntityId");
            stmt.push_sql(
                " GROUP BY projectId, name, primaryEntityId, primaryEntityType, metricPointId\
                 ) WHERE isDeleted = false AND retentionDate >= now() AND time >= ",
            );
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.start));
            stmt.push_sql(" AND time <= ");
            stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(req.end));
            if let Some(st) = resource_type {
                append_primary_entity_type_is(&mut stmt, st, true);
            } else if norm_key == "primaryEntityId" {
                append_primary_entity_type_is_service(&mut stmt, true);
            }
            if let Some(attrs) = req.body.get("attributes").and_then(Value::as_object) {
                append_attribute_filters(&mut stmt, attrs, validate_attribute_key)?;
            }
            if !is_resource && !is_column {
                stmt.push_sql(" AND mapContains(attributes, ");
                stmt.push_text_param(norm_key, ParamOptions::plain());
                stmt.push_sql(")");
            }
        } else {
            if is_resource {
                stmt.push_sql("SELECT toString(primaryEntityId) AS value, count() AS count FROM ");
            } else if is_column {
                stmt.push_sql(&format!(
                    "SELECT toString({norm_key}) AS value, count() AS count FROM "
                ));
            } else {
                stmt.push_sql("SELECT attributes[");
                stmt.push_text_param(norm_key, ParamOptions::plain());
                stmt.push_sql("] AS value, count() AS count FROM ");
            }
            stmt.push_identifier(state.client.database());
            stmt.push_sql(".");
            stmt.push_identifier(sig.table);
            append_common_where(&mut stmt, sig, &req)?;
            if let Some(st) = resource_type {
                append_primary_entity_type_is(&mut stmt, st, false);
            } else if norm_key == "primaryEntityId" {
                append_primary_entity_type_is_service(&mut stmt, false);
            }
            append_signal_filters(&mut stmt, sig, &req.body, req.hashed_addresses.as_ref())?;
            append_originals_only(&mut stmt, sig);
            if !is_resource && !is_column {
                stmt.push_sql(" AND ");
                stmt.append(&rows_with_attribute(norm_key));
            }
        }

        if let Some(resources) = resources {
            // Searched already, by what people call them.
            stmt.push_sql(" AND primaryEntityId IN ");
            stmt.push_text_array_param(&ids_of(resources), ParamOptions::plain());
        } else if let Some(search) = search_in(raw_key) {
            if is_resource {
                let pat = format!("%{}%", escape_ilike_pattern(search));
                stmt.push_sql(" AND toString(primaryEntityId) ILIKE ");
                stmt.push_text_param(&pat, ParamOptions::plain());
            } else if is_column {
                let col_expr = format!("toString({norm_key})");
                stmt.push_sql(" AND ");
                append_ilike_with_hashed(
                    &mut stmt,
                    &col_expr,
                    search,
                    is_hashed_text_column(sig, norm_key)
                        .then_some(req.hashed_addresses.as_ref())
                        .flatten(),
                );
            } else {
                stmt.push_sql(" AND ");
                append_attr_ilike_with_hashed(
                    &mut stmt,
                    norm_key,
                    search,
                    req.hashed_addresses.as_ref(),
                );
            }
        }

        stmt.push_sql(&format!(
            " GROUP BY value HAVING value != '' ORDER BY count DESC LIMIT {limit}"
        ));
        compiled_queries.push((raw_key.clone(), stmt));
    }

    // Run every facet query concurrently so one slow/timed-out key never blocks the rest.
    // Only genuine timeouts are reported in `timedOutFacets`; hard ClickHouse errors propagate.
    let mut set: JoinSet<(String, Result<Vec<Value>, ou_db_ch::ClickHouseError>)> = JoinSet::new();
    let settings = QuerySettings::interactive().with_bound_scan_memory(true);
    for (key, stmt) in compiled_queries {
        let client = state.client.clone();
        let s = settings.clone();
        set.spawn(async move {
            let res = client.query_statement_json_values(&stmt, &s).await;
            (key, res)
        });
    }

    let mut results_by_key: HashMap<String, Vec<Value>> = HashMap::new();
    let mut timed_out: Vec<String> = Vec::new();
    while let Some(joined) = set.join_next().await {
        match joined {
            Ok((key, Ok(rows))) => {
                let formatted: Vec<Value> = rows
                    .iter()
                    .filter_map(Value::as_object)
                    .map(|o| {
                        json!({
                            "value": o.get("value").and_then(Value::as_str).unwrap_or(""),
                            "count": json_to_u64(o.get("count")),
                        })
                    })
                    .collect();
                results_by_key.insert(key, formatted);
            }
            Ok((key, Err(err))) if err.is_timeout() => {
                results_by_key.insert(key.clone(), Vec::new());
                timed_out.push(key);
            }
            Ok((_key, Err(err))) => {
                return Err(AnalyticsApiError::from(err));
            }
            Err(join_err) => {
                return Err(AnalyticsApiError::Internal(format!(
                    "Facet query task failed: {join_err}"
                )));
            }
        }
    }

    let mut facets = Map::new();
    for key in &keys {
        let counted = results_by_key.remove(key).unwrap_or_default();
        let values = match listed.remove(key) {
            Some(resources) => with_counts(resources, &counted),
            None => counted,
        };
        facets.insert(key.clone(), Value::Array(values));
    }
    timed_out.sort();

    Ok((
        StatusCode::OK,
        Json(json!({
            "facets": facets,
            "timedOutFacets": timed_out,
        })),
    )
        .into_response())
}

// ============================================================================
// Attributes Handlers
// ============================================================================

pub(super) async fn logs_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_LOG).await
}
pub(super) async fn logs_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_LOG).await
}
pub(super) async fn metrics_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_METRIC).await
}
pub(super) async fn metrics_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_METRIC).await
}
pub(super) async fn traces_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_TRACE).await
}
pub(super) async fn traces_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_TRACE).await
}
pub(super) async fn exceptions_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_EXCEPTION).await
}
pub(super) async fn exceptions_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_EXCEPTION).await
}
pub(super) async fn security_events_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_SECURITY).await
}
pub(super) async fn security_events_get_attribute_values(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attribute_values(st, h, b, SIG_SECURITY).await
}
pub(super) async fn profiles_get_attributes(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    run_signal_attributes(st, h, b, SIG_PROFILE).await
}
