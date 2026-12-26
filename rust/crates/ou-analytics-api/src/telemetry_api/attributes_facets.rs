//! Virtual resource facets (`ResourceFacetCatalog`) and parallel facets.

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
/// discriminator stored in ClickHouse (`ResourceFacetCatalog.ts`).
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
        "serverlessFunctionId" => Some("ServerlessFunction"),
        "cloudResourceId" => Some("CloudResource"),
        "rumApplicationId" => Some("RealUserMonitor"),
        "iotFleetId" => Some("IoTDevice"),
        "databaseServerId" => Some("DatabaseServer"),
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
// Parallel Facets (`timedOutFacets` + `facetSearchText` + Full Signal Filters)
// ============================================================================

/// Maximum facet keys accepted in one parallel `/telemetry/*/facets` request.
const MAX_FACET_KEYS_PER_REQUEST: usize = 64;

/// The span types, which the pages offer as one choice: root spans, entry spans or all.
const SPAN_TYPES: [&str; 2] = ["isRootSpan", "isEntrySpan"];

/// Whether `key` is a facet of the spans with something and those without it.
fn is_span_flag(sig: SignalSpec, key: &str) -> bool {
    sig.table == SIG_TRACE.table && (key == "hasException" || SPAN_TYPES.contains(&key))
}

/// The spans with a flag and those without it, each counted also when there is none.
fn flag_values(counted: &[Value]) -> Vec<Value> {
    ["true", "false"]
        .into_iter()
        .map(|flag| {
            let found = counted.iter().find(|value| value["value"] == flag);
            found
                .cloned()
                .unwrap_or_else(|| json!({ "value": flag, "count": 0 }))
        })
        .collect()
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

    // How many spans each type has does not depend on the type that is chosen: the page shows the
    // three numbers side by side.
    let mut of_every_type = req.body.clone();
    of_every_type.remove("rootOnly");
    of_every_type.remove("entryOnly");

    let metric_names = extract_opt_string_vec(&req.body, "metricNames").unwrap_or_default();
    let use_mutable_metrics =
        sig.table == SIG_METRIC.table && all_mutable_metric_names(&metric_names);

    let mut compiled_queries: Vec<(String, Statement)> = Vec::new();
    for raw_key in &keys {
        let norm_key = normalize_facet_key(raw_key);
        let resource_type = resource_facet_service_type(norm_key);
        let is_resource = resource_type.is_some();
        let resources = listed.get(raw_key);
        if resources.is_some_and(Vec::is_empty) {
            continue;
        }
        let is_column = !is_resource && sig.dimensions.contains(&norm_key);
        let is_flag = is_span_flag(sig, norm_key);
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
            let filters = if is_flag && SPAN_TYPES.contains(&norm_key) {
                &of_every_type
            } else {
                &req.body
            };
            append_signal_filters(&mut stmt, sig, filters, req.hashed_addresses.as_ref())?;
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
        } else if let Some(search) = search_in(raw_key).filter(|_| !is_flag) {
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
                    // A span's name may hold an address.
                    (norm_key == "name")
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

        // A flag is not a list to cut short: one of its two counts would read 0.
        let values = if is_flag { limit.max(2) } else { limit };
        stmt.push_sql(&format!(
            " GROUP BY value HAVING value != '' ORDER BY count DESC LIMIT {values}"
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
        ou_runtime::requests::spawn_in(&mut set, async move {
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
            None if is_span_flag(sig, key) && !timed_out.contains(key) => flag_values(&counted),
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
