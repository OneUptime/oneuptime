//! Generic `BaseAnalyticsAPI` Axum router factory mounting all 15 ClickHouse
//! CRUD analytics models from `ou-schema-ir`, plus `AuditLog` and `CloudCost`
//! subclass extensions (`BaseAnalyticsAPI.ts`, `AuditLogAPI.ts`, `CloudCostAPI.ts`).

use crate::audit_log_access::{
    get_types_read_in_full, hold_entries_to_reader, interaction_props_for_caller,
    normalize_audit_log_changes, read_related_record_names_for_held_entry, reads_everything,
    with_audit_log_resource_type_spellings, AuditLogHiddenReads, AUDIT_LOG_CHANGES_COLUMN,
    AUDIT_LOG_CREATE_REFUSED_MESSAGE, AUDIT_LOG_NAME_COLUMN, COLUMNS_AN_ENTRY_IS_HELD_BY,
};
use crate::caller::RequestCaller;
use crate::hashed_address::{bind_query_for_hashed_addresses, HashedAddressSignal};
use crate::pprof::hydrate_profile_sample_rows;
use crate::query_rewrites::{bind_security_watchlists, rewrite_resource_entity_filters};
use crate::scope::{
    authorize_and_scope_query, authorize_and_scope_query_with_columns, check_create_row_scope,
    denied_columns_for_table, held_permissions_for_caller, owned_through_for_table, CallerContext,
    CheckedColumns, OperationKind, SnappedWindowBucket, SnappedWindowCache,
};
use crate::{AnalyticsApiError, AnalyticsApiState, RouteError};
use axum::extract::{Path, Query as AxumQuery, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, is_distribution_point_type, is_mutable_metric_name,
    parse_datetime_value, to_array_text, AggregateRequest, AggregationInterval, AggregationType,
    ChParamType, ClickHouseError, CompiledQuery, CountRequest, FindRequest, LogProjectionRouter,
    MetricRollupRouter, MetricRoutingHints, QuerySettings, SortOrder, SpanProjectionRouter,
    Statement, StatementGenerator, TopKConfig,
};
use ou_db_pg::InteractionProps;
use ou_schema_ir::{ch_tables, find_ch_table, ChTableDescriptor};
use ou_wire::{copy_safe_json_value, ListData, DEFAULT_LIMIT, LIMIT_PER_PROJECT};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// FOCUS specification version header emitted by `POST /cloud-cost/export`.
pub use crate::cloud_cost::focus::CLOUD_COST_FOCUS_VERSION;

/// Query string parameters for `get-list`. As in Node, the page is read from
/// the query string only, each number as a `PositiveNumber` reads it.
#[derive(Debug, Deserialize, Default)]
pub struct ListQueryParams {
    /// Pagination offset.
    pub skip: Option<String>,
    /// Page size (at most `LIMIT_PER_PROJECT`).
    pub limit: Option<String>,
    /// Optional `"csv"` output format (`?output-type=csv`).
    #[serde(rename = "output-type")]
    pub output_type: Option<String>,
}

/// Builds the complete `BaseAnalyticsAPI` Axum router dynamically from all 15
/// `crud_api_path` ClickHouse models in `ou-schema-ir`, plus `AuditLog` and
/// `CloudCost` extensions.
pub fn build_base_analytics_router(state: Arc<AnalyticsApiState>) -> Router {
    let mut router = Router::new();

    let crud_tables = ch_tables()
        .iter()
        .filter_map(|table| table.crud_api_path.map(|path| (table, path)));
    for (table, path) in crud_tables {
        let table_ref: &'static ChTableDescriptor = table;

        router = router
            .route(
                &format!("{path}/get-list"),
                post({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller,
                          params: AxumQuery<ListQueryParams>,
                          body: Option<Json<Value>>| async move {
                        handle_get_list(st, table_ref, headers, params.0, body.map(|b| b.0)).await
                    }
                })
                .get({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, params: AxumQuery<ListQueryParams>| async move {
                        handle_get_list(st, table_ref, headers, params.0, None).await
                    }
                }),
            )
            .route(
                &format!("{path}/aggregate"),
                post({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, body: Option<Json<Value>>| async move {
                        handle_aggregate(st, table_ref, headers, body.map(|b| b.0)).await
                    }
                })
                .get({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller| async move {
                        handle_aggregate(st, table_ref, headers, None).await
                    }
                }),
            )
            .route(
                &format!("{path}/count"),
                post({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, body: Option<Json<Value>>| async move {
                        handle_count(st, table_ref, headers, body.map(|b| b.0)).await
                    }
                }),
            )
            .route(
                &format!("{path}/{{id}}/get-item"),
                post({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller,
                          Path(id): Path<String>,
                          body: Option<Json<Value>>| async move {
                        handle_get_item(st, table_ref, headers, id, body.map(|b| b.0)).await
                    }
                })
                .get({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, Path(id): Path<String>| async move {
                        handle_get_item(st, table_ref, headers, id, None).await
                    }
                }),
            )
            .route(
                path,
                post({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, body: Json<Value>| async move {
                        handle_create_item(st, table_ref, headers, body.0).await
                    }
                }),
            )
            .route(
                &format!("{path}/{{id}}"),
                put({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, Path(id): Path<String>, body: Json<Value>| async move {
                        handle_update_item(st, table_ref, headers, id, body.0).await
                    }
                })
                .delete({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, Path(id): Path<String>| async move {
                        handle_delete_item(st, table_ref, headers, id).await
                    }
                }),
            );
    }

    // Subclass extensions: AuditLog & CloudCost
    router
        .route(
            "/audit-log/{id}/related-record-names",
            get(handle_audit_log_related_record_names),
        )
        .route(
            "/cloud-cost/breakdown",
            post(crate::cloud_cost::routes::handle_cloud_cost_breakdown),
        )
        .route(
            "/cloud-cost/export",
            post(crate::cloud_cost::routes::handle_cloud_cost_export),
        )
        .route(
            "/cloud-cost-view/{id}/allocation",
            post(crate::cloud_cost::view_routes::handle_allocation),
        )
        .route(
            "/cloud-cost-group/{id}/spend",
            post(crate::cloud_cost::view_routes::handle_group_spend),
        )
        .with_state(state)
        .layer(axum::middleware::from_fn(crate::attach_request_id))
}

// ============================================================================
// Core CRUD & Aggregate Handlers
// ============================================================================

async fn handle_get_list(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    params: ListQueryParams,
    raw_body: Option<Value>,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(raw_body.as_ref(), table, OperationKind::Read)
        .await?;
    let safe_body = raw_body
        .map(|v| copy_safe_json_value(&v))
        .unwrap_or_else(|| json!({}));
    let body_obj = safe_body.as_object();

    let skip = read_positive_number(params.skip.as_deref(), 0)?;
    let limit = read_positive_number(params.limit.as_deref(), u64::from(DEFAULT_LIMIT))?;
    let Some(limit) = u32::try_from(limit)
        .ok()
        .filter(|limit| *limit <= LIMIT_PER_PROJECT)
    else {
        return Err(RouteError::from(AnalyticsApiError::BadData(format!(
            "Limit should be less than {LIMIT_PER_PROJECT}"
        ))));
    };

    let mut query = body_obj
        .and_then(|o| o.get("query"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    reads_original_occurrences(table, &mut query);
    if table.table_name == "AuditLogV2" {
        with_audit_log_resource_type_spellings(&mut query);
    }
    let mut select = parse_bool_key_list(body_obj.and_then(|o| o.get("select")));
    let group_by = parse_bool_key_list(body_obj.and_then(|o| o.get("groupBy")));
    let sort = parse_sort_terms(body_obj.and_then(|o| o.get("sort")))?;

    let query_cols: Vec<String> = query.keys().cloned().collect();
    let mut select_cols: Vec<String> = select.clone();
    select_cols.extend(group_by.iter().cloned());
    let sort_cols: Vec<String> = sort.iter().map(|(c, _)| c.clone()).collect();

    authorize_and_scope_query_with_columns(
        &caller,
        table,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &query_cols,
            select: &select_cols,
            sort: &sort_cols,
        },
    )?;

    bind_post_auth_read_query(&state, &caller, table, &mut query).await?;
    if table.table_name == "MetricItemV3" && looks_for_exemplars(&query) {
        // Attributes have no index, and most metrics never carry an exemplar: the host's or
        // cluster's own key column keeps the scan to its rows, and changes none of the answer.
        query = MetricRollupRouter::with_raw_entity_key_prune(&query).0;
    }

    // When a non-admin omits `select` (and `groupBy`), project only columns
    // the caller may read so denied columns (e.g. `retentionDate`) are never leaked.
    if select.is_empty() && group_by.is_empty() && !(caller.is_root || caller.is_master_admin) {
        select = readable_default_columns(&caller, table);
    }

    let is_audit_log = table.table_name == "AuditLogV2";
    let audit_props = is_audit_log.then(|| interaction_props_for_caller(&caller));
    let mut added_audit_cols: Vec<&'static str> = Vec::new();
    let mut audit_held = false;

    if let Some(ref props) = audit_props {
        let hidden = AuditLogHiddenReads::of(&query, &sort, &group_by, None);
        if !reads_everything(props)
            && hidden.any()
            && hold_audit_log_query_to_reader(&state, table, &mut query, props, hidden.values)
                .await?
        {
            if params.output_type.as_deref() == Some("csv") {
                return Ok(list_csv_response(rows_to_csv(&select, &[])));
            }
            let list_data: ListData<Value> =
                ListData::new(Vec::new(), skip, skip, limit).with_has_more(false);
            return Ok((StatusCode::OK, Json(list_data)).into_response());
        }
        let selects_hidden = select.is_empty()
            || select
                .iter()
                .any(|c| c == AUDIT_LOG_CHANGES_COLUMN || c == AUDIT_LOG_NAME_COLUMN);
        if group_by.is_empty() && !reads_everything(props) && selects_hidden {
            audit_held = true;
            if !select.is_empty() {
                for &col in COLUMNS_AN_ENTRY_IS_HELD_BY {
                    if !select.iter().any(|c| c == col) {
                        select.push(col.to_string());
                        added_audit_cols.push(col);
                    }
                }
                if props.is_multi_tenant_request && !select.iter().any(|c| c == "projectId") {
                    select.push("projectId".to_string());
                    added_audit_cols.push("projectId");
                }
            }
        }
    }

    let hydrate_profile_stacks = table.table_name == "ProfileSampleItemV3"
        && group_by.is_empty()
        && (select.is_empty() || select.iter().any(|c| c == "stacktrace"));
    let mut added_profile_cols: Vec<&'static str> = Vec::new();
    if hydrate_profile_stacks && !select.is_empty() {
        if !select.iter().any(|c| c == "stacktraceHash") {
            select.push("stacktraceHash".to_string());
            added_profile_cols.push("stacktraceHash");
        }
        if caller.tenant_id.is_none() && !select.iter().any(|c| c == "projectId") {
            select.push("projectId".to_string());
            added_profile_cols.push("projectId");
        }
    }

    let overfetch_limit = limit.saturating_add(1);
    let gen = StatementGenerator::new(table, state.client.database());
    let mut compiled = gen.to_find_statement(&FindRequest {
        query,
        select,
        sort,
        group_by,
        limit: overfetch_limit,
        skip,
    })?;

    let mut rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;

    let has_more = rows.len() > limit as usize;
    if has_more {
        rows.truncate(limit as usize);
    }

    if hydrate_profile_stacks {
        hydrate_profile_sample_rows(&state.client, caller.tenant_id.as_deref(), &mut rows).await;
        if !added_profile_cols.is_empty() {
            for row in &mut rows {
                if let Some(obj) = row.as_object_mut() {
                    for &col in &added_profile_cols {
                        obj.remove(col);
                    }
                }
            }
            compiled
                .columns
                .retain(|c| !added_profile_cols.contains(&c.as_str()));
        }
    }

    if let Some(ref props) = audit_props {
        if audit_held {
            hold_entries_to_reader(&mut rows, props, state.pg_pool()).await;
            if !added_audit_cols.is_empty() {
                for row in &mut rows {
                    if let Some(obj) = row.as_object_mut() {
                        for &col in &added_audit_cols {
                            obj.remove(col);
                        }
                    }
                }
                compiled
                    .columns
                    .retain(|c| !added_audit_cols.contains(&c.as_str()));
            }
        } else {
            for row in &mut rows {
                normalize_audit_log_changes(row);
            }
        }
    }

    // Exactly "csv", as Node's Response compares it (serialize CSV before wire-wrapping ObjectID/DateTime).
    if params.output_type.as_deref() == Some("csv") {
        return Ok(list_csv_response(rows_to_csv(&compiled.columns, &rows)));
    }

    for row in &mut rows {
        serialize_analytics_row_for_wire(table, row);
    }

    let lower_bound = skip
        .saturating_add(rows.len() as u64)
        .saturating_add(u64::from(has_more));
    let list_data = ListData::new(rows, lower_bound, skip, limit).with_has_more(has_more);
    Ok((StatusCode::OK, Json(list_data)).into_response())
}

async fn handle_aggregate(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    raw_body: Option<Value>,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(raw_body.as_ref(), table, OperationKind::Read)
        .await?;
    let safe_body = raw_body
        .map(|v| copy_safe_json_value(&v))
        .unwrap_or_else(|| json!({}));

    let agg_obj = safe_body
        .as_object()
        .and_then(|o| o.get("aggregateBy"))
        .and_then(Value::as_object)
        .ok_or_else(|| AnalyticsApiError::BadData("AggregateBy is required".to_string()))?;

    let mut req = parse_aggregate_request(
        table,
        agg_obj,
        safe_body.as_object().and_then(|o| o.get("groupBy")),
    )?;

    // Server-side limit clamp (<= LIMIT_PER_PROJECT) before cache key computation
    if req.limit > LIMIT_PER_PROJECT {
        req.limit = LIMIT_PER_PROJECT;
    }
    reads_original_occurrences(table, &mut req.query);
    if table.table_name == "AuditLogV2" {
        with_audit_log_resource_type_spellings(&mut req.query);
    }

    let raw_query_snapshot = req.query.clone();

    let query_cols: Vec<String> = req.query.keys().cloned().collect();
    let mut select_cols = vec![
        req.aggregate_column_name.clone(),
        req.aggregation_timestamp_column_name.clone(),
    ];
    select_cols.extend(req.group_by.iter().cloned());
    let sort_cols: Vec<String> = req.sort.iter().map(|(c, _)| c.clone()).collect();

    // Authorize & scope BEFORE checking the cache (prevents cross-tenant/unauthorized cache leaks!)
    authorize_and_scope_query_with_columns(
        &caller,
        table,
        OperationKind::Read,
        &mut req.query,
        CheckedColumns {
            query: &query_cols,
            select: &select_cols,
            sort: &sort_cols,
        },
    )?;

    bind_post_auth_read_query(&state, &caller, table, &mut req.query).await?;

    if table.table_name == "AuditLogV2" {
        let props = interaction_props_for_caller(&caller);
        let hidden = AuditLogHiddenReads::of(
            &req.query,
            &req.sort,
            &req.group_by,
            Some(&req.aggregate_column_name),
        );
        if !reads_everything(&props)
            && hidden.any()
            && hold_audit_log_query_to_reader(&state, table, &mut req.query, &props, hidden.values)
                .await?
        {
            return Ok((
                StatusCode::OK,
                Json(json!({ "data": [], "truncated": false })),
            )
                .into_response());
        }
    }

    // AuditLogV2 and SecurityEventItemV1 answers depend on per-reader permissions
    // or mutable watchlists and are never shared across readers in cache.
    let shares_cache = !matches!(table.table_name, "AuditLogV2" | "SecurityEventItemV1");
    let bucket =
        SnappedWindowBucket::for_window(Some(req.start_timestamp), Some(req.end_timestamp));
    let cache_key = if shares_cache {
        caller.tenant_id.as_deref().map(|tenant| {
            let key_payload = json!({
                "rawQuery": raw_query_snapshot,
                "scopedQuery": req.query,
                "startTimestamp": { "_type": "DateTime", "value": req.start_timestamp.to_rfc3339() },
                "endTimestamp": { "_type": "DateTime", "value": req.end_timestamp.to_rfc3339() },
                "aggregationType": req.aggregation_type,
                "aggregateColumnName": req.aggregate_column_name,
                "aggregationTimestampColumnName": req.aggregation_timestamp_column_name,
                "aggregationInterval": req.aggregation_interval,
                "timezone": req.timezone,
                "groupBy": req.group_by,
                "groupByAttributeKeys": req.group_by_attribute_keys,
                "includeSampleAttributes": req.include_sample_attributes,
                "topK": req.top_k,
                "sort": req.sort,
                "limit": req.limit,
                "skip": req.skip,
            });
            SnappedWindowCache::build_key(
                &format!("{}-aggregate", table.class_name),
                tenant,
                &key_payload,
                bucket,
            )
        })
    } else {
        None
    };

    if let Some(ref key) = cache_key {
        if let Some(cached) = state.cache.get_json(key).await {
            return Ok((StatusCode::OK, Json(cached)).into_response());
        }
    }

    let metric_hints = if table.table_name == "MetricItemV3" {
        resolve_metric_routing_hints(&state, &req).await
    } else {
        MetricRoutingHints::default()
    };

    let compiled = compile_table_aggregate(table, state.client.database(), &req, &metric_hints)?;
    let rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;

    let total_groups: Option<u64> =
        rows.first()
            .and_then(|r| r.get("__total_groups"))
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            });

    let mut group_cols = req.group_by.clone();
    if !req.group_by_attribute_keys.is_empty() && !group_cols.iter().any(|c| c == "attributes") {
        group_cols.push("attributes".to_string());
    }

    let mut data: Vec<Value> = Vec::with_capacity(rows.len());
    for obj in rows.iter().filter_map(Value::as_object) {
        let Some(ts_val) = obj.get(&req.aggregation_timestamp_column_name) else {
            continue;
        };
        let raw_val = obj
            .get(&req.aggregate_column_name)
            .cloned()
            .unwrap_or(Value::Null);
        let num_val = match raw_val {
            Value::String(s) => s
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            other => other,
        };
        let mut item = Map::new();
        item.insert("timestamp".to_string(), format_aggregate_timestamp(ts_val));
        item.insert("value".to_string(), num_val);
        item.extend(
            group_cols
                .iter()
                .filter_map(|g| obj.get(g).map(|v| (g.clone(), v.clone()))),
        );
        data.push(Value::Object(item));
    }

    let applied_limit = if req.limit == 0 { 1000 } else { req.limit } as usize;
    let mut truncated = rows.len() >= applied_limit;
    if let (Some(tk), Some(tg)) = (req.top_k, total_groups) {
        if tg > u64::from(tk.count) {
            truncated = true;
        }
    }

    let mut response_obj = Map::new();
    response_obj.insert("data".to_string(), Value::Array(data));
    if let Some(tg) = total_groups {
        response_obj.insert("totalGroups".to_string(), json!(tg));
    }
    response_obj.insert("truncated".to_string(), Value::Bool(truncated));
    let response_value = Value::Object(response_obj);

    if let Some(ref key) = cache_key {
        state.cache.set_json(key, &response_value, bucket).await;
    }

    Ok((StatusCode::OK, Json(response_value)).into_response())
}

async fn handle_count(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    raw_body: Option<Value>,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(raw_body.as_ref(), table, OperationKind::Read)
        .await?;
    let safe_body = raw_body
        .map(|v| copy_safe_json_value(&v))
        .unwrap_or_else(|| json!({}));
    let body_obj = safe_body.as_object();

    let mut query = body_obj
        .and_then(|o| o.get("query"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    reads_original_occurrences(table, &mut query);
    if table.table_name == "AuditLogV2" {
        with_audit_log_resource_type_spellings(&mut query);
    }
    let group_by = parse_bool_key_list(body_obj.and_then(|o| o.get("groupBy")));
    let exact = body_obj
        .and_then(|o| o.get("exact"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let query_cols: Vec<String> = query.keys().cloned().collect();
    authorize_and_scope_query_with_columns(
        &caller,
        table,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &query_cols,
            select: &group_by,
            sort: &[],
        },
    )?;

    bind_post_auth_read_query(&state, &caller, table, &mut query).await?;

    if table.table_name == "AuditLogV2" {
        let props = interaction_props_for_caller(&caller);
        let hidden = AuditLogHiddenReads::of(&query, &[], &group_by, None);
        if !reads_everything(&props)
            && hidden.any()
            && hold_audit_log_query_to_reader(&state, table, &mut query, &props, hidden.values)
                .await?
        {
            return Ok((StatusCode::OK, Json(json!({ "count": 0 }))).into_response());
        }
    }

    let count_req = CountRequest {
        query,
        group_by,
        exact,
    };

    let compiled = compile_count(table, state.client.database(), &count_req)?;

    let rows = match state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await
    {
        Ok(rows) => rows,
        Err(err) if err.is_timeout() && !exact => {
            // Non-exact count timeout returns 0 gracefully; exact count surfaces 504
            return Ok((StatusCode::OK, Json(json!({ "count": 0 }))).into_response());
        }
        Err(err) => return Err(RouteError::from(err)),
    };

    let count = rows
        .first()
        .and_then(|r| r.get("count"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .unwrap_or(0);

    Ok((StatusCode::OK, Json(json!({ "count": count }))).into_response())
}

/// The statement a count of `table` runs, as the count route compiles it: spans and logs
/// through their projections' routers, every other table by its statement generator.
pub(crate) fn compile_count(
    table: &ChTableDescriptor,
    database: &str,
    request: &CountRequest,
) -> Result<CompiledQuery, ClickHouseError> {
    Ok(match table.table_name {
        "SpanItemV3" => {
            SpanProjectionRouter::new(database)
                .route_count(request)?
                .compiled
        }
        "LogItemV3" => {
            LogProjectionRouter::new(database)
                .route_count(request)?
                .compiled
        }
        _ => StatementGenerator::new(table, database).to_count_statement(request)?,
    })
}

async fn handle_get_item(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    id: String,
    raw_body: Option<Value>,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(raw_body.as_ref(), table, OperationKind::Read)
        .await?;
    let safe_body = raw_body
        .map(|v| copy_safe_json_value(&v))
        .unwrap_or_else(|| json!({}));
    let mut select = parse_bool_key_list(safe_body.as_object().and_then(|o| o.get("select")));

    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(id));

    authorize_and_scope_query_with_columns(
        &caller,
        table,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &["_id".to_string()],
            select: &select,
            sort: &[],
        },
    )?;

    if select.is_empty() && !(caller.is_root || caller.is_master_admin) {
        select = readable_default_columns(&caller, table);
    }

    let is_audit_log = table.table_name == "AuditLogV2";
    let audit_props = is_audit_log.then(|| interaction_props_for_caller(&caller));
    let mut added_audit_cols: Vec<&'static str> = Vec::new();
    let mut audit_held = false;
    if let Some(ref props) = audit_props {
        let selects_hidden = select.is_empty()
            || select
                .iter()
                .any(|c| c == AUDIT_LOG_CHANGES_COLUMN || c == AUDIT_LOG_NAME_COLUMN);
        if !reads_everything(props) && selects_hidden {
            audit_held = true;
            if !select.is_empty() {
                for &col in COLUMNS_AN_ENTRY_IS_HELD_BY {
                    if !select.iter().any(|c| c == col) {
                        select.push(col.to_string());
                        added_audit_cols.push(col);
                    }
                }
                if props.is_multi_tenant_request && !select.iter().any(|c| c == "projectId") {
                    select.push("projectId".to_string());
                    added_audit_cols.push("projectId");
                }
            }
        }
    }

    let hydrate_profile_stacks = table.table_name == "ProfileSampleItemV3"
        && (select.is_empty() || select.iter().any(|c| c == "stacktrace"));
    let mut added_profile_cols: Vec<&'static str> = Vec::new();
    if hydrate_profile_stacks && !select.is_empty() {
        if !select.iter().any(|c| c == "stacktraceHash") {
            select.push("stacktraceHash".to_string());
            added_profile_cols.push("stacktraceHash");
        }
        if caller.tenant_id.is_none() && !select.iter().any(|c| c == "projectId") {
            select.push("projectId".to_string());
            added_profile_cols.push("projectId");
        }
    }

    let gen = StatementGenerator::new(table, state.client.database());
    let compiled = gen.to_find_statement(&FindRequest {
        query,
        select,
        sort: Vec::new(),
        group_by: Vec::new(),
        limit: 1,
        skip: 0,
    })?;

    let rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    let Some(mut item) = rows.into_iter().next() else {
        return Err(RouteError::from(AnalyticsApiError::NotFound(format!(
            "{} not found.",
            table.singular_name
        ))));
    };

    if hydrate_profile_stacks {
        hydrate_profile_sample_rows(
            &state.client,
            caller.tenant_id.as_deref(),
            std::slice::from_mut(&mut item),
        )
        .await;
        if !added_profile_cols.is_empty() {
            if let Some(obj) = item.as_object_mut() {
                for &col in &added_profile_cols {
                    obj.remove(col);
                }
            }
        }
    }

    if let Some(ref props) = audit_props {
        if audit_held {
            hold_entries_to_reader(std::slice::from_mut(&mut item), props, state.pg_pool()).await;
            if !added_audit_cols.is_empty() {
                if let Some(obj) = item.as_object_mut() {
                    for &col in &added_audit_cols {
                        obj.remove(col);
                    }
                }
            }
        } else {
            normalize_audit_log_changes(&mut item);
        }
    }

    serialize_analytics_row_for_wire(table, &mut item);
    Ok((StatusCode::OK, Json(item)).into_response())
}

async fn handle_create_item(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    raw_body: Value,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(Some(&raw_body), table, OperationKind::Create)
        .await?;
    if table.table_name == "AuditLogV2" && !caller.is_root {
        return Err(RouteError::from(AnalyticsApiError::NotAuthorized(
            AUDIT_LOG_CREATE_REFUSED_MESSAGE.to_string(),
        )));
    }
    let safe_body = copy_safe_json_value(&raw_body);
    let mut item = safe_body
        .as_object()
        .and_then(|o| o.get("data"))
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| {
            AnalyticsApiError::BadData(
                "Invalid request body. Expected { \"data\": { ... } }.".to_string(),
            )
        })?;

    // A `retentionDate` sent as null is none sent: the server sets it, and the column check never
    // sees it (`setRetentionDateOnCreate`).
    if item.get("retentionDate").is_some_and(Value::is_null) {
        item.remove("retentionDate");
    }

    let mut scope_query = Map::new();
    let cols: Vec<String> = item.keys().cloned().collect();
    authorize_and_scope_query(
        &caller,
        table,
        OperationKind::Create,
        &mut scope_query,
        &cols,
    )?;

    // Every analytics table is tenant-scoped on `projectId`.
    if let Some(ref tenant) = caller.tenant_id {
        item.insert("projectId".to_string(), Value::String(tenant.clone()));
    }

    check_create_row_scope(&caller, table, &item)?;

    // Every model with a CRUD path has an `_id` and a `createdAt`
    // (`AnalyticsBaseModel`): the row keeps an id it was sent with, and its
    // creation time is the server's, whatever was sent (`sanitizeCreate`).
    if !item.contains_key("_id") {
        item.insert("_id".to_string(), Value::String(Uuid::now_v7().to_string()));
    }
    let now = Utc::now();
    item.insert(
        "createdAt".to_string(),
        Value::String(format_clickhouse_datetime(now)),
    );
    if table.find_column("retentionDate").is_some() && !item.contains_key("retentionDate") {
        // The retention its table's service gives the row (`getRetentionDateOnCreate`): a
        // telemetry row its resource's, a cost allocation its cluster's, a monitor log the
        // installation's, a change event what it marks'. Where no PostgreSQL holds the
        // retentions (a route built without one), the route's default window.
        let kept_until = match state.pg_pool() {
            Some(pool) => {
                crate::created_row_retention::retention_date_on_create(
                    pool,
                    table.table_name,
                    &item,
                    now,
                )
                .await?
            }
            None => {
                let year = if table.table_name == crate::change_event_retention::CHANGE_EVENT_TABLE
                {
                    crate::change_event_retention::change_event_retention_date(None, &item, now)
                        .await?
                } else {
                    None
                };
                Some(
                    year.unwrap_or_else(|| {
                        now + ChronoDuration::days(state.default_retention_days)
                    }),
                )
            }
        };
        // A table whose service gives none, or a row that lacks what it is worked out from,
        // must send one, as only the server may (`checkRequiredFields`).
        let retention = kept_until
            .ok_or_else(|| AnalyticsApiError::BadData("retentionDate is required".to_string()))?;
        item.insert(
            "retentionDate".to_string(),
            Value::String(format_clickhouse_datetime(retention)),
        );
    }

    crate::created_rows::fill_columns_worked_out_on_create(table.table_name, &mut item);

    let mut row_val = Value::Object(item);
    let payload = format!("{row_val}\n");
    state
        .client
        .insert_json_each_row_bytes(table.table_name, payload.as_bytes())
        .await?;

    if let Some(emitter) = state.realtime_emitter() {
        let tenant_id = row_val.get("projectId").and_then(Value::as_str);
        let record_id = row_val.get("_id").and_then(Value::as_str);
        if let (Some(tenant_id), Some(record_id)) = (tenant_id, record_id) {
            let owner_id = owned_through_for_table(table.table_name)
                .and_then(|owned| row_val.get(owned.fk_column))
                .and_then(Value::as_str);
            emitter.emit_create(table.table_name, tenant_id, record_id, owner_id);
        }
    }

    serialize_analytics_row_for_wire(table, &mut row_val);
    Ok((StatusCode::OK, Json(row_val)).into_response())
}

async fn handle_update_item(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    id: String,
    raw_body: Value,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(Some(&raw_body), table, OperationKind::Update)
        .await?;
    let safe_body = copy_safe_json_value(&raw_body);
    let mut data = safe_body
        .as_object()
        .and_then(|o| o.get("data"))
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| {
            AnalyticsApiError::BadData(
                "Invalid request body. The update payload should be an object of the form { \"data\": { ...fields to update... } }."
                    .to_string(),
            )
        })?;

    // Strip immutable system columns
    data.remove("_id");
    data.remove("createdAt");
    data.remove("updatedAt");

    if data.is_empty() {
        return Err(RouteError::from(AnalyticsApiError::BadData(
            "No fields to update. Please include at least one field to update in the \"data\" object of the request body."
                .to_string(),
        )));
    }

    let update_cols: Vec<String> = data.keys().cloned().collect();
    let mut write_query = Map::new();
    write_query.insert("_id".to_string(), Value::String(id.clone()));
    authorize_and_scope_query(
        &caller,
        table,
        OperationKind::Update,
        &mut write_query,
        &update_cols,
    )?;

    ensure_row_reachable_for_write(
        &state,
        &caller,
        table,
        &id,
        &write_query,
        OperationKind::Update,
    )
    .await?;

    let gen = StatementGenerator::new(table, state.client.database());
    let stmt = gen.to_update_statement(&write_query, &data)?;
    state
        .client
        .execute_statement(&stmt, &QuerySettings::default())
        .await?;

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

async fn handle_delete_item(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    id: String,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(None, table, OperationKind::Delete)
        .await?;
    let mut write_query = Map::new();
    write_query.insert("_id".to_string(), Value::String(id.clone()));
    authorize_and_scope_query(&caller, table, OperationKind::Delete, &mut write_query, &[])?;

    ensure_row_reachable_for_write(
        &state,
        &caller,
        table,
        &id,
        &write_query,
        OperationKind::Delete,
    )
    .await?;

    let gen = StatementGenerator::new(table, state.client.database());
    let del_stmts = gen.to_delete_statements(&write_query)?;
    state
        .client
        .execute_row_deletion(&del_stmts, &QuerySettings::default())
        .await?;

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// Checks whether a row exists under the write scope; if absent, distinguishes
/// `404` (not readable at all) from `422` (readable, but caller may not modify it).
async fn ensure_row_reachable_for_write(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    table: &'static ChTableDescriptor,
    id: &str,
    write_query: &Map<String, Value>,
    op: OperationKind,
) -> Result<(), AnalyticsApiError> {
    let gen = StatementGenerator::new(table, state.client.database());
    let exists_write = gen.to_exists_statement(write_query)?;
    let write_rows = state
        .client
        .query_statement_json_values(&exists_write.statement, &exists_write.settings)
        .await?;
    if !write_rows.is_empty() {
        return Ok(());
    }

    // Not in write scope: check read scope to choose 422 vs 404. The write was
    // authorized, and a write's authorization holds the read's
    // (`checkModelLevelReadForWrite`), so the read's is too.
    let mut read_query = Map::new();
    read_query.insert("_id".to_string(), Value::String(id.to_string()));
    authorize_and_scope_query(caller, table, OperationKind::Read, &mut read_query, &[])?;
    let exists_read = gen.to_exists_statement(&read_query)?;
    let read_rows = state
        .client
        .query_statement_json_values(&exists_read.statement, &exists_read.settings)
        .await?;
    if !read_rows.is_empty() {
        return Err(AnalyticsApiError::NotAuthorized(format!(
            "You can read this {} but do not have permission to {} it.",
            table.singular_name,
            op.as_str()
        )));
    }

    Err(AnalyticsApiError::NotFound(format!(
        "{} not found.",
        table.singular_name
    )))
}

// ============================================================================
// Subclass Extensions: AuditLog & CloudCost
// ============================================================================

async fn handle_audit_log_related_record_names(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    if Uuid::parse_str(&id).is_err() {
        return Err(RouteError::from(AnalyticsApiError::BadData(
            "Audit Log ID is not valid.".to_string(),
        )));
    }
    let table = schema_table("AuditLogV2")?;
    let caller = headers.caller_for(None, table, OperationKind::Read).await?;

    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(id.clone()));
    authorize_and_scope_query(&caller, table, OperationKind::Read, &mut query, &[])?;

    let gen = StatementGenerator::new(table, state.client.database());
    let compiled = gen.to_find_statement(&FindRequest {
        query,
        select: vec![
            "_id".to_string(),
            "projectId".to_string(),
            "resourceType".to_string(),
            "resourceId".to_string(),
            "changes".to_string(),
        ],
        sort: Vec::new(),
        group_by: Vec::new(),
        limit: 1,
        skip: 0,
    })?;

    let rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    let Some(mut entry) = rows.into_iter().next() else {
        return Err(RouteError::from(AnalyticsApiError::NotFound(
            "Audit Log not found.".to_string(),
        )));
    };

    let props = interaction_props_for_caller(&caller);
    hold_entries_to_reader(std::slice::from_mut(&mut entry), &props, state.pg_pool()).await;
    let body = read_related_record_names_for_held_entry(&entry, &props, state.pg_pool()).await;
    Ok((StatusCode::OK, Json(body)).into_response())
}

// ============================================================================
// Shared Parsing, Compilation & CSV Helpers
// ============================================================================

/// Columns selected when a non-admin caller omits `select`: every column of
/// `table` not denied to the caller (so server-only columns such as
/// `retentionDate` are never leaked on default selects).
fn readable_default_columns(caller: &CallerContext, table: &ChTableDescriptor) -> Vec<String> {
    let mut denied = caller.denied_columns.clone();
    if !caller.is_multi_tenant_query {
        let held = held_permissions_for_caller(caller, caller.tenant_id.as_deref());
        denied.extend(denied_columns_for_table(&held, table, OperationKind::Read));
    } else if !caller.project_scopes.is_empty() {
        let mut union_denied = BTreeSet::new();
        for scope in caller.project_scopes.values() {
            union_denied.extend(scope.denied_columns.iter().cloned());
        }
        denied.extend(union_denied);
    } else {
        let held = held_permissions_for_caller(caller, None);
        denied.extend(denied_columns_for_table(&held, table, OperationKind::Read));
    }
    table
        .columns()
        .iter()
        .filter(|col| !denied.contains(col.key))
        .map(|col| col.key.to_string())
        .collect()
}

/// Holds an `AuditLogV2` query that filters, orders, groups or aggregates by
/// `resourceName` or `changes` to only the resource types the reader reads in
/// full (`AuditLogService.holdQueryToReader`). Returns `Ok(true)` when no
/// matching resource type is read in full (caller should return empty/0).
async fn hold_audit_log_query_to_reader(
    state: &AnalyticsApiState,
    table: &'static ChTableDescriptor,
    query: &mut Map<String, Value>,
    props: &InteractionProps,
    values: bool,
) -> Result<bool, AnalyticsApiError> {
    let gen = StatementGenerator::new(table, state.client.database());
    let compiled = gen.to_find_statement(&FindRequest {
        query: query.clone(),
        select: vec!["resourceType".to_string()],
        group_by: vec!["resourceType".to_string()],
        sort: vec![("resourceType".to_string(), SortOrder::Asc)],
        limit: LIMIT_PER_PROJECT,
        skip: 0,
    })?;
    let rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    let mut matched_types: Vec<String> = Vec::new();
    for row in &rows {
        if let Some(rt) = row
            .get("resourceType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if !matched_types.iter().any(|existing| existing == rt) {
                matched_types.push(rt.to_string());
            }
        }
    }
    let read_in_full = get_types_read_in_full(&matched_types, values, props);
    if read_in_full.len() == matched_types.len() {
        return Ok(false);
    }
    if read_in_full.is_empty() {
        return Ok(true);
    }
    query.insert(
        "resourceType".to_string(),
        json!({ "_type": "Includes", "value": read_in_full }),
    );
    Ok(false)
}

/// A table every build of the schema IR holds.
pub(crate) fn schema_table(name: &str) -> Result<&'static ChTableDescriptor, AnalyticsApiError> {
    find_ch_table(name).ok_or(AnalyticsApiError::Internal(format!(
        "{name} missing from Schema-IR"
    )))
}

/// One crash, counted once: a list, count or aggregate of exception
/// occurrences reads those that repeat none, as Node's
/// `ExceptionInstanceService` reads them (`readsOriginalOccurrences`). A query
/// reads repeats only by asking: by `duplicateOf`, or by an occurrence's `_id`.
/// Put in before the query's columns are checked, as Node's hooks run before
/// its read check.
fn reads_original_occurrences(table: &ChTableDescriptor, query: &mut Map<String, Value>) {
    if table.table_name == "ExceptionItemV3"
        && !query.contains_key("duplicateOf")
        && !query.contains_key("_id")
    {
        query.insert("duplicateOf".to_string(), Value::String(String::new()));
    }
}

/// Rows of `table` as `caller` may read them, held as the list route holds its reads (a
/// service's `findBy` with the caller's props): the occurrences that repeat none, the query
/// held to the caller's projects, resources and columns, then its post-authorization
/// rewrites. For a route that reads telemetry on a person's behalf; the rows as ClickHouse
/// writes them.
pub(crate) async fn find_as_caller(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    table: &'static ChTableDescriptor,
    mut query: Map<String, Value>,
    select: Vec<String>,
    sort: Vec<(String, SortOrder)>,
    limit: u32,
) -> Result<Vec<Value>, AnalyticsApiError> {
    reads_original_occurrences(table, &mut query);
    let query_columns: Vec<String> = query.keys().cloned().collect();
    let sort_columns: Vec<String> = sort.iter().map(|(column, _)| column.clone()).collect();
    authorize_and_scope_query_with_columns(
        caller,
        table,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &query_columns,
            select: &select,
            sort: &sort_columns,
        },
    )?;
    bind_post_auth_read_query(state, caller, table, &mut query).await?;
    let compiled = StatementGenerator::new(table, state.client.database()).to_find_statement(
        &FindRequest {
            query,
            select,
            sort,
            group_by: Vec::new(),
            limit,
            skip: 0,
        },
    )?;
    Ok(state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?)
}

/// Maximum metric names inspected for point-type lookup on an `Includes` query.
const MAX_POINT_TYPE_LOOKUP_NAMES: usize = 200;
const POINT_TYPE_HIT_TTL: Duration = Duration::from_secs(300);
const POINT_TYPE_MISS_TTL: Duration = Duration::from_secs(30);
const POINT_TYPE_NONE_SENTINEL: &str = "__none__";

fn extract_metric_names_for_point_type(query: &Map<String, Value>) -> Vec<String> {
    let Some(raw) = query.get("name") else {
        return Vec::new();
    };
    if let Some(s) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return vec![s.to_string()];
    }
    if let Some(obj) = raw.as_object() {
        if obj.get("_type").and_then(Value::as_str) == Some("Includes") {
            if let Some(arr) = obj.get("value").and_then(Value::as_array) {
                let mut seen = BTreeSet::new();
                let mut names = Vec::new();
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        if seen.insert(s.to_string()) {
                            names.push(s.to_string());
                            if names.len() >= MAX_POINT_TYPE_LOOKUP_NAMES {
                                break;
                            }
                        }
                    }
                }
                return names;
            }
        }
    }
    Vec::new()
}

fn extract_project_id_from_query(query: &Map<String, Value>) -> Option<String> {
    let raw = query.get("projectId")?;
    raw.as_str()
        .or_else(|| {
            raw.as_object()
                .and_then(|o| o.get("value"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Resolves `MetricRoutingHints::point_type` for `MetricItemV3` aggregate queries so
/// `Histogram`, `ExponentialHistogram`, and `Summary` metrics bypass 1m scalar MVs and
/// use distribution-aware aggregation (`sum(value)/sum(count)` for Avg, `sum(count)` for
/// Count, `min(min)` for Min, `max(max)` for Max) instead of raw `sum(value)` (#14437).
async fn resolve_metric_routing_hints(
    state: &AnalyticsApiState,
    req: &AggregateRequest,
) -> MetricRoutingHints {
    if req
        .query
        .get("name")
        .and_then(Value::as_str)
        .is_some_and(is_mutable_metric_name)
    {
        return MetricRoutingHints {
            is_mutable_metric: true,
            ..MetricRoutingHints::default()
        };
    }
    if req.aggregate_column_name != "value" || req.aggregation_type.percentile_level().is_some() {
        return MetricRoutingHints::default();
    }
    let Some(project_id) = extract_project_id_from_query(&req.query) else {
        return MetricRoutingHints::default();
    };
    let names = extract_metric_names_for_point_type(&req.query);
    if names.is_empty() {
        return MetricRoutingHints::default();
    }

    let cache = state.cache.backend();
    let mut resolved: HashMap<String, Option<String>> = HashMap::with_capacity(names.len());
    let mut missing: Vec<String> = Vec::new();

    for name in &names {
        let key = format!("metric-point-type:{project_id}:{name}");
        match cache.get(&key).await {
            Ok(Some(cached)) => {
                let pt =
                    (cached != POINT_TYPE_NONE_SENTINEL && !cached.is_empty()).then_some(cached);
                resolved.insert(name.clone(), pt);
            }
            _ => missing.push(name.clone()),
        }
    }

    if !missing.is_empty() {
        let mut stmt = Statement::from_sql("SELECT name, any(metricPointType) AS pt FROM ");
        stmt.push_identifier(state.client.database());
        stmt.push_sql(".MetricItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, project_id.clone());
        if missing.len() == 1 {
            stmt.push_sql(" AND name = ");
            stmt.push_param(ChParamType::String, missing[0].clone());
        } else {
            stmt.push_sql(" AND name IN ");
            stmt.push_param(ChParamType::ArrayString, to_array_text(&missing));
        }
        stmt.push_sql(" AND retentionDate >= now() GROUP BY name");

        match state
            .client
            .query_statement_json_values(&stmt, &QuerySettings::suggestion())
            .await
        {
            Ok(rows) => {
                let mut found: HashMap<String, String> = HashMap::new();
                for row in rows {
                    if let Some(obj) = row.as_object() {
                        let mname = obj.get("name").and_then(Value::as_str).unwrap_or("");
                        let pt = obj.get("pt").and_then(Value::as_str).unwrap_or("");
                        if !mname.is_empty() && !pt.is_empty() {
                            found.insert(mname.to_string(), pt.to_string());
                        }
                    }
                }
                for name in missing {
                    let key = format!("metric-point-type:{project_id}:{name}");
                    if let Some(pt) = found.remove(&name) {
                        let _ = cache.set(&key, pt.clone(), POINT_TYPE_HIT_TTL).await;
                        resolved.insert(name, Some(pt));
                    } else {
                        let _ = cache
                            .set(
                                &key,
                                POINT_TYPE_NONE_SENTINEL.to_string(),
                                POINT_TYPE_MISS_TTL,
                            )
                            .await;
                        resolved.insert(name, None);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    project_id = %project_id,
                    "metricPointType lookup failed; falling back to default routing"
                );
            }
        }
    }

    // If any queried metric is a distribution type, route through distribution-aware aggregation.
    let mut chosen: Option<String> = None;
    for name in &names {
        if let Some(Some(pt)) = resolved.get(name) {
            if is_distribution_point_type(Some(pt.as_str())) {
                return MetricRoutingHints {
                    point_type: Some(pt.clone()),
                    ..MetricRoutingHints::default()
                };
            }
            if chosen.is_none() {
                chosen = Some(pt.clone());
            }
        }
    }

    MetricRoutingHints {
        point_type: chosen,
        ..MetricRoutingHints::default()
    }
}

fn compile_table_aggregate(
    table: &'static ChTableDescriptor,
    database: &str,
    req: &AggregateRequest,
    metric_hints: &MetricRoutingHints,
) -> Result<ou_db_ch::CompiledQuery, AnalyticsApiError> {
    match table.table_name {
        "MetricItemV3" => Ok(MetricRollupRouter::new(database)
            .route_aggregate(req, metric_hints)?
            .compiled),
        "SpanItemV3" => Ok(SpanProjectionRouter::new(database)
            .route_aggregate(req)?
            .compiled),
        "LogItemV3" => Ok(LogProjectionRouter::new(database)
            .route_aggregate(req)?
            .compiled),
        _ => Ok(StatementGenerator::new(table, database).to_aggregate_statement(req)?),
    }
}

fn parse_bool_key_list(val: Option<&Value>) -> Vec<String> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Vec::new();
    };
    obj.iter()
        .filter(|(_, v)| v.as_bool().unwrap_or(false))
        .map(|(k, _)| k.clone())
        .collect()
}

fn parse_sort_terms(val: Option<&Value>) -> Result<Vec<(String, SortOrder)>, AnalyticsApiError> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let dir = match v.as_str() {
            Some("ASC" | "asc" | "Ascending") => SortOrder::Asc,
            Some("DESC" | "desc" | "Descending") => SortOrder::Desc,
            other => {
                return Err(AnalyticsApiError::BadData(format!(
                    "Invalid sort direction for {k:?}: {other:?}. Sort it \"ASC\" or \"DESC\"."
                )));
            }
        };
        out.push((k.clone(), dir));
    }
    Ok(out)
}

/// Node's `AggregationType` values, in its order.
const AGGREGATION_TYPES: &str = "Max, Min, Sum, Avg, Count, P50, P75, P90, P95, P99";
/// Node's `AggregationInterval` values, in its order.
const AGGREGATION_INTERVALS: &str =
    "Minute, FiveMinutes, FifteenMinutes, ThirtyMinutes, Hour, Day, Week, Month, Year, Total";

/// Whether JavaScript reads `value` as false (`null`, `false`, `0`, `""`), as
/// Node's `!aggregateBy.<field>` checks do.
fn is_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => !b,
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => false,
    }
}

/// A refused value as a message shows it: a string as it is, any other value
/// as JSON. (Node shows such a value as JavaScript prints it, `[object Object]`
/// for an object; no client sends one.)
fn shown(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), ToString::to_string)
}

/// A column the aggregate names, required as Node requires it.
fn read_required_column(
    obj: &Map<String, Value>,
    field: &str,
) -> Result<String, AnalyticsApiError> {
    let value = obj.get(field);
    if is_falsy(value) {
        return Err(AnalyticsApiError::BadData(format!("{field} is required")));
    }
    Ok(value.map(shown).unwrap_or_default())
}

/// Reads an `aggregateBy`, refusing what Node's
/// `AnalyticsDatabaseService.aggregateBy` refuses, in the order it checks.
fn parse_aggregate_request(
    table: &ChTableDescriptor,
    obj: &Map<String, Value>,
    outer_group_by: Option<&Value>,
) -> Result<AggregateRequest, AnalyticsApiError> {
    let query = obj
        .get("query")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let type_value = obj.get("aggregationType");
    if is_falsy(type_value) {
        return Err(AnalyticsApiError::BadData(
            "aggregationType is required".to_string(),
        ));
    }
    let type_value = type_value.cloned().unwrap_or_default();
    let agg_type: AggregationType = serde_json::from_value(type_value.clone()).map_err(|_| {
        AnalyticsApiError::BadData(format!(
            "Invalid aggregationType: {}. Allowed values: {AGGREGATION_TYPES}",
            shown(&type_value)
        ))
    })?;

    let aggregation_interval: Option<AggregationInterval> = match obj.get("aggregationInterval") {
        None => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| {
            AnalyticsApiError::BadData(format!(
                "Invalid aggregationInterval: {}. Allowed values: {AGGREGATION_INTERVALS}",
                shown(v)
            ))
        })?),
    };

    let aggregation_timestamp_column_name =
        read_required_column(obj, "aggregationTimestampColumnName")?;
    let aggregate_column_name = read_required_column(obj, "aggregateColumnName")?;
    if table.find_column(&aggregate_column_name).is_none() {
        return Err(AnalyticsApiError::BadData(format!(
            "Invalid aggregateColumnName: {aggregate_column_name}"
        )));
    }
    if table
        .find_column(&aggregation_timestamp_column_name)
        .is_none()
    {
        return Err(AnalyticsApiError::BadData(format!(
            "Invalid aggregationTimestampColumnName: {aggregation_timestamp_column_name}"
        )));
    }

    // Node's AggregateBy types both ends of the window as required and reads
    // them unchecked; an aggregate without one is refused here.
    let start_timestamp = obj
        .get("startTimestamp")
        .ok_or_else(|| AnalyticsApiError::BadData("startTimestamp is required".to_string()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
    let end_timestamp = obj
        .get("endTimestamp")
        .ok_or_else(|| AnalyticsApiError::BadData("endTimestamp is required".to_string()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;

    let timezone = obj
        .get("timezone")
        .and_then(Value::as_str)
        .map(ToString::to_string);

    let mut group_by = parse_bool_key_list(obj.get("groupBy"));
    if group_by.is_empty() {
        group_by = parse_bool_key_list(outer_group_by);
    }
    for col in &group_by {
        if table.find_column(col).is_none() {
            return Err(AnalyticsApiError::BadData(format!(
                "Invalid groupBy column: {col}"
            )));
        }
    }

    let group_by_attribute_keys: Vec<String> = obj
        .get("groupByAttributeKeys")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let include_sample_attributes = obj
        .get("includeSampleAttributes")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let top_k: Option<TopKConfig> = match obj.get("topK") {
        Some(Value::Null) | None => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|_| AnalyticsApiError::BadData(format!("Invalid topK: {v}")))?,
        ),
    };

    let sort = parse_sort_terms(obj.get("sort"))?;
    let limit = obj
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
        .unwrap_or(1000);
    let skip = obj.get("skip").and_then(Value::as_u64).unwrap_or(0);

    Ok(AggregateRequest {
        query,
        start_timestamp,
        end_timestamp,
        aggregation_type: agg_type,
        aggregate_column_name,
        aggregation_timestamp_column_name,
        aggregation_interval,
        timezone,
        group_by,
        group_by_attribute_keys,
        include_sample_attributes,
        top_k,
        sort,
        limit,
        skip,
    })
}

/// Converts JSON rows into RFC 4180 CSV text.
pub fn rows_to_csv(columns: &[String], rows: &[Value]) -> String {
    let mut cols: Vec<String> = columns.to_vec();
    if cols.is_empty() {
        let mut seen = BTreeMap::new();
        for row in rows {
            if let Some(obj) = row.as_object() {
                for k in obj.keys() {
                    seen.insert(k.clone(), ());
                }
            }
        }
        cols = seen.into_keys().collect();
    }

    let mut out = String::with_capacity(rows.len() * 64 + 64);
    for (idx, col) in cols.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&escape_csv_field(col));
    }
    out.push('\n');

    for row in rows {
        for (idx, col) in cols.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let cell = value_to_csv_cell(row.get(col));
            out.push_str(&escape_csv_field(&cell));
        }
        out.push('\n');
    }
    out
}

/// A count from the query string, read as Node's `PositiveNumber` reads one:
/// the whole number the text starts with (`parseInt`), refused when the text
/// starts with none or it is below zero. Absent or empty: `default`.
fn read_positive_number(text: Option<&str>, default: u64) -> Result<u64, AnalyticsApiError> {
    let Some(raw) = text.filter(|raw| !raw.is_empty()) else {
        return Ok(default);
    };
    let trimmed = raw.trim();
    let (negative, unsigned) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let digits_end = unsigned
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(unsigned.len());
    if digits_end == 0 {
        return Err(AnalyticsApiError::BadData(format!(
            "Invalid number: \"{}\".",
            refused_value(trimmed)
        )));
    }
    // Only digits, so the parse fails only past u64::MAX: as many as there can be.
    let number = unsigned[..digits_end].parse::<u64>().unwrap_or(u64::MAX);
    if negative && number > 0 {
        return Err(AnalyticsApiError::BadData(
            "positiveNumber cannot be less than 0".to_string(),
        ));
    }
    Ok(number)
}

/// As much of a refused value as an error message repeats (`refusedValue`):
/// its first 80 UTF-16 units, never half a character, then `…`.
fn refused_value(text: &str) -> String {
    const MAX_REFUSED_VALUE_LENGTH: usize = 80;
    if text.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let mut cut = String::new();
    for ch in text.chars() {
        units += ch.len_utf16();
        if units > MAX_REFUSED_VALUE_LENGTH {
            break;
        }
        cut.push(ch);
    }
    cut.push('…');
    cut
}

/// Escapes a single CSV field according to RFC 4180.
pub fn escape_csv_field(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Text a CSV cell holds. A string that would start a spreadsheet formula
/// (`=`, `+`, `-`, `@`, a tab or a return) starts with an apostrophe instead,
/// as Node's `JsonToCsv` and `toCloudCostCsvField` defuse it; a number is a
/// number, its sign no formula.
fn value_to_csv_cell(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) if s.starts_with(['=', '+', '-', '@', '\t', '\r']) => {
            format!("'{s}")
        }
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// A list answered as CSV, with the headers Node's `setCsvResponseHeaders`
/// sends: a download, never a page a browser would sniff and run.
///
/// The cells are quoted only where they must be (RFC 4180), where Node's
/// json2csv quotes every string; and an empty list answers its header row,
/// where Node fails with a server error.
fn list_csv_response(csv: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"export.csv\"",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; frame-ancestors 'none'",
            ),
        ],
        csv,
    )
        .into_response()
}

/// Whether a list of metrics asks for its exemplars: the rows that name a trace
/// (`MetricService.isExemplarListQuery`).
fn looks_for_exemplars(query: &Map<String, Value>) -> bool {
    query.get("traceId").is_some_and(|filter| {
        filter.get("_type").and_then(Value::as_str) == Some("NotEqual")
            && filter
                .get("value")
                .is_none_or(|value| value.is_null() || value.as_str() == Some(""))
    })
}

/// Runs post-authorization analytics query rewrites (`#14251`):
/// - `ResourceEntityFilter`: rewrites `resourceFilters` / `excludedResourceFilters`
///   into `resourceEntityScopes` on `LogItemV3` and `SpanItemV3`.
/// - `HashedAddressSearch`: binds IP address searches to also match the project's
///   keyed `[HASHED:<16 hex>]` tokens on `LogItemV3`, `SpanItemV3`, and `ExceptionItemV3`.
/// - `SecurityWatchlistQueryBinder`: authorizes and binds `OnWatchlist` / `NotOnWatchlist`
///   operators into server-bound `__BoundWatchlist` predicates on `SecurityEventItemV1`.
pub(crate) async fn bind_post_auth_read_query(
    state: &AnalyticsApiState,
    caller: &CallerContext,
    table: &ChTableDescriptor,
    query: &mut Map<String, Value>,
) -> Result<(), AnalyticsApiError> {
    let project_id = caller
        .tenant_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            query
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(ToString::to_string);

    if matches!(table.table_name, "LogItemV3" | "SpanItemV3") {
        rewrite_resource_entity_filters(query, state.pg_pool(), project_id.as_deref()).await;
    }

    let hashed_signal = match table.table_name {
        "LogItemV3" => Some(HashedAddressSignal::Logs),
        "SpanItemV3" => Some(HashedAddressSignal::Traces),
        "ExceptionItemV3" => Some(HashedAddressSignal::Exceptions),
        _ => None,
    };
    if let Some(signal) = hashed_signal {
        let secret = state.encryption_secret();
        bind_query_for_hashed_addresses(
            query,
            state.pg_pool(),
            &secret,
            project_id.as_deref(),
            caller.is_multi_tenant_query,
            signal,
        )
        .await;
    }

    if table.table_name == "SecurityEventItemV1" {
        bind_security_watchlists(query, caller, state.pg_pool()).await?;
    }

    Ok(())
}

/// Formats an aggregate bucket timestamp into Node's wire ISO-8601 UTC string
/// (`Date.prototype.toJSON()`, e.g. `"2026-11-30T10:15:00.000Z"`).
pub fn format_aggregate_timestamp(raw: &Value) -> Value {
    if let Ok(dt) = parse_datetime_value(raw) {
        return Value::String(dt.to_rfc3339_opts(SecondsFormat::Millis, true));
    }
    raw.clone()
}

/// Serializes one ClickHouse entity row into Node's `BaseAnalyticsAPI` / `JSONFunctions`
/// wire format using `ou-schema-ir` column types:
/// - `"Object ID"` -> `{"_type": "ObjectID", "value": "..."}`
/// - `"Date"` / `"DateTime64"` -> `{"_type": "DateTime", "value": "2026-...Z"}`
/// - `"Number"` / `"UInt8"` / `"Big Number"` / `"UInt64"` / `"Long Number"` -> JSON number
///   (normalizing 64-bit integers quoted as strings by ClickHouse < 25.8)
/// - `"Decimal"` -> JSON number
pub fn serialize_analytics_row_for_wire(table: &ChTableDescriptor, row: &mut Value) {
    let Some(obj) = row.as_object_mut() else {
        return;
    };
    for (col_name, val) in obj.iter_mut() {
        if val.is_null() {
            continue;
        }
        let Some(col) = table.find_column(col_name) else {
            continue;
        };
        match col.column_type {
            "Object ID" => {
                if let Some(s) = val.as_str() {
                    if !s.is_empty() {
                        *val = json!({ "_type": "ObjectID", "value": s });
                    }
                }
            }
            "Date" | "DateTime64" => {
                let already_wrapped = val
                    .as_object()
                    .and_then(|o| o.get("_type"))
                    .and_then(Value::as_str)
                    == Some("DateTime");
                if !already_wrapped {
                    if let Ok(dt) = parse_datetime_value(val) {
                        *val = json!({
                            "_type": "DateTime",
                            "value": dt.to_rfc3339_opts(SecondsFormat::Millis, true),
                        });
                    }
                }
            }
            "Number" | "UInt8" | "Big Number" | "UInt64" | "Long Number" => {
                if let Some(s) = val.as_str() {
                    let trimmed = s.trim();
                    if let Ok(u) = trimmed.parse::<u64>() {
                        *val = Value::Number(serde_json::Number::from(u));
                    } else if let Ok(i) = trimmed.parse::<i64>() {
                        *val = Value::Number(serde_json::Number::from(i));
                    }
                }
            }
            "Decimal" => {
                if let Some(s) = val.as_str() {
                    if let Ok(f) = s.trim().parse::<f64>() {
                        if let Some(n) = serde_json::Number::from_f64(f) {
                            *val = Value::Number(n);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caller::CallerResolver;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::request::Parts;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct StaticOwnerCallers {
        tenant_id: String,
    }

    #[async_trait]
    impl CallerResolver for StaticOwnerCallers {
        async fn resolve_caller(
            &self,
            _request: &Parts,
            _body: Option<&Value>,
        ) -> Result<CallerContext, AnalyticsApiError> {
            let mut permissions = BTreeSet::new();
            permissions.insert("ProjectOwner".to_string());
            Ok(CallerContext {
                tenant_id: Some(self.tenant_id.clone()),
                user_id: Some("22222222-2222-2222-2222-222222222222".to_string()),
                permissions,
                ..CallerContext::default()
            })
        }
    }

    fn base_agg_body() -> Map<String, Value> {
        json!({
            "query": {},
            "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
            "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
            "aggregationType": "P95",
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "aggregationInterval": "FiveMinutes"
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }

    #[test]
    fn parse_aggregate_request_validates_group_by_against_table_schema() -> TestResult {
        let table = schema_table("MetricItemV3")?;
        let sqli = "name, (SELECT count() FROM system.tables)--";

        // 1. Malicious groupBy inside aggregateBy is refused with 400 BadData.
        let mut inner_sqli = base_agg_body();
        inner_sqli.insert("groupBy".to_string(), json!({ sqli: true }));
        let err = parse_aggregate_request(table, &inner_sqli, None)
            .err()
            .ok_or("expected BadData for malicious inner groupBy")?;
        assert!(
            matches!(&err, AnalyticsApiError::BadData(msg) if msg.contains("Invalid groupBy column")),
            "unexpected error: {err:?}"
        );

        // 2. Malicious outer groupBy is also refused with 400 BadData.
        let plain = base_agg_body();
        let outer = json!({ sqli: true });
        let err = parse_aggregate_request(table, &plain, Some(&outer))
            .err()
            .ok_or("expected BadData for malicious outer groupBy")?;
        assert!(
            matches!(&err, AnalyticsApiError::BadData(msg) if msg.contains("Invalid groupBy column")),
            "unexpected error: {err:?}"
        );

        // 3. Unknown bare identifier column in groupBy is refused.
        let mut unknown = base_agg_body();
        unknown.insert("groupBy".to_string(), json!({ "notARealColumn": true }));
        assert!(matches!(
            parse_aggregate_request(table, &unknown, None),
            Err(AnalyticsApiError::BadData(_))
        ));

        // 4. Valid schema column in inner or outer groupBy is accepted.
        let mut valid_inner = base_agg_body();
        valid_inner.insert("groupBy".to_string(), json!({ "name": true }));
        let parsed = parse_aggregate_request(table, &valid_inner, None)?;
        assert_eq!(parsed.group_by, vec!["name".to_string()]);

        let valid_outer = json!({ "name": true });
        let parsed_outer = parse_aggregate_request(table, &plain, Some(&valid_outer))?;
        assert_eq!(parsed_outer.group_by, vec!["name".to_string()]);
        Ok(())
    }

    #[tokio::test]
    async fn metric_aggregate_route_rejects_sqli_and_executes_valid_group_by_on_live_clickhouse(
    ) -> TestResult {
        let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
        let project_id = "11111111-1111-1111-1111-111111111111";

        let rows_ndjson = format!(
            "{}\n{}\n",
            json!({
                "_id": "m-1",
                "projectId": project_id,
                "primaryEntityId": "svc-1",
                "name": "cpu.usage",
                "metricPointType": "Gauge",
                "value": 42.0,
                "time": "2026-05-14 10:01:00.000000000",
                "timeUnixNano": 1_778_752_860_000_000_000_i64,
                "attributes": { "region": "eu" },
                "retentionDate": "2099-01-01 00:00:00",
                "createdAt": "2026-05-14 10:01:00"
            }),
            json!({
                "_id": "m-2",
                "projectId": project_id,
                "primaryEntityId": "svc-1",
                "name": "mem.usage",
                "metricPointType": "Gauge",
                "value": 75.0,
                "time": "2026-05-14 10:02:00.000000000",
                "timeUnixNano": 1_778_752_920_000_000_000_i64,
                "attributes": { "region": "us" },
                "retentionDate": "2099-01-01 00:00:00",
                "createdAt": "2026-05-14 10:02:00"
            })
        );
        client
            .insert_json_each_row_bytes("MetricItemV3", rows_ndjson.as_bytes())
            .await?;

        let state = Arc::new(AnalyticsApiState::new(
            client,
            Arc::new(StaticOwnerCallers {
                tenant_id: project_id.to_string(),
            }),
        ));
        let router = build_base_analytics_router(state);

        let post_aggregate = |body: Value| {
            let app = router.clone();
            async move {
                let req = Request::builder()
                    .method(Method::POST)
                    .uri("/metrics/aggregate")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))?;
                let resp = app.oneshot(req).await?;
                let status = resp.status();
                let bytes = resp.into_body().collect().await?.to_bytes();
                let parsed: Value = serde_json::from_slice(&bytes)?;
                Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((status, parsed))
            }
        };

        // 1. Malicious groupBy (both inside aggregateBy and outer body) -> 400 Bad Request.
        let sqli = "name, (SELECT count() FROM system.tables)--";
        let (status, body) = post_aggregate(json!({
            "aggregateBy": {
                "query": {},
                "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
                "aggregationType": "P95",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "FiveMinutes",
                "groupBy": { sqli: true }
            }
        }))
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body.to_string().contains("Invalid groupBy column"),
            "expected Invalid groupBy column refusal: {body}"
        );

        let (status, body) = post_aggregate(json!({
            "groupBy": { sqli: true },
            "aggregateBy": {
                "query": {},
                "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
                "aggregationType": "Avg",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "FiveMinutes"
            }
        }))
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        // 2. Out-of-bounds topK -> 400 Bad Request from ou-db-ch validation.
        let (status, body) = post_aggregate(json!({
            "aggregateBy": {
                "query": {},
                "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
                "aggregationType": "Avg",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "FiveMinutes",
                "groupBy": { "name": true },
                "topK": { "count": 0, "rankBy": "Max" }
            }
        }))
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        // 3. Valid P95 and Avg grouped by `name` execute cleanly on live ClickHouse.
        let (status, body) = post_aggregate(json!({
            "aggregateBy": {
                "query": {
                    "name": "cpu.usage",
                    "time": {
                        "_type": "InBetween",
                        "startValue": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                        "endValue": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" }
                    }
                },
                "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
                "aggregationType": "P95",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "FiveMinutes",
                "groupBy": { "name": true }
            }
        }))
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let p95_data = body["data"].as_array().ok_or("data array")?;
        assert_eq!(p95_data.len(), 1, "{body}");
        assert_eq!(p95_data[0]["name"], json!("cpu.usage"));
        assert_eq!(p95_data[0]["value"].as_f64(), Some(42.0));

        let (status, body) = post_aggregate(json!({
            "aggregateBy": {
                "query": {
                    "time": {
                        "_type": "InBetween",
                        "startValue": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                        "endValue": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" }
                    }
                },
                "startTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:00:00Z" },
                "endTimestamp": { "_type": "DateTime", "value": "2026-05-14T10:10:00Z" },
                "aggregationType": "Avg",
                "aggregateColumnName": "value",
                "aggregationTimestampColumnName": "time",
                "aggregationInterval": "FiveMinutes",
                "groupBy": { "name": true }
            }
        }))
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let avg_data = body["data"].as_array().ok_or("data array")?;
        assert_eq!(avg_data.len(), 2, "{body}");
        assert!(avg_data.iter().any(|r| r["name"] == json!("cpu.usage")));
        assert!(avg_data.iter().any(|r| r["name"] == json!("mem.usage")));
        Ok(())
    }

    #[test]
    fn metric_point_type_and_project_id_query_extractors_cover_all_forms() {
        assert!(extract_metric_names_for_point_type(&Map::new()).is_empty());
        let plain: Map<String, Value> = json!({ "name": " cpu.usage " })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            extract_metric_names_for_point_type(&plain),
            vec!["cpu.usage"]
        );

        let many: Vec<Value> = (0..210).map(|i| json!(format!("m.{i}"))).collect();
        let mut inc = Map::new();
        inc.insert("name".into(), json!({ "_type": "Includes", "value": many }));
        assert_eq!(
            extract_metric_names_for_point_type(&inc).len(),
            MAX_POINT_TYPE_LOOKUP_NAMES
        );

        let other: Map<String, Value> = json!({ "name": { "_type": "Search", "value": "x" } })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(extract_metric_names_for_point_type(&other).is_empty());

        let pid_str: Map<String, Value> = json!({ "projectId": " p1 " })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            extract_project_id_from_query(&pid_str).as_deref(),
            Some("p1")
        );
        let pid_obj: Map<String, Value> =
            json!({ "projectId": { "_type": "ObjectID", "value": " p2 " } })
                .as_object()
                .cloned()
                .unwrap_or_default();
        assert_eq!(
            extract_project_id_from_query(&pid_obj).as_deref(),
            Some("p2")
        );
        assert!(extract_project_id_from_query(&Map::new()).is_none());

        // serialize_analytics_row_for_wire: negative integer, Decimal string, DateTime wrapping
        if let Some(table) = ou_schema_ir::find_ch_table("MetricItemV3") {
            let mut row = json!({
                "value": "42.5",
                "count": "-7",
                "time": "2026-06-01T12:00:00Z"
            });
            serialize_analytics_row_for_wire(table, &mut row);
            assert_eq!(row["value"].as_f64(), Some(42.5));
        }
    }
}
