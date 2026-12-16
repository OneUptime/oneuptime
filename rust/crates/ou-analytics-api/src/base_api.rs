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
    denied_columns_for_table, held_permissions_for_caller, CallerContext, CheckedColumns,
    OperationKind, SnappedWindowBucket, SnappedWindowCache,
};
use crate::{AnalyticsApiError, AnalyticsApiState, RouteError};
use axum::extract::{Path, Query as AxumQuery, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, is_distribution_point_type, is_mutable_metric_name,
    parse_datetime_value, to_array_text, AggregateRequest, AggregationInterval, AggregationType,
    ChParamType, CountRequest, FindRequest, LogProjectionRouter, MetricRollupRouter,
    MetricRoutingHints, ParamOptions, QuerySettings, SortOrder, SpanProjectionRouter, Statement,
    StatementGenerator, TopKConfig,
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
pub const CLOUD_COST_FOCUS_VERSION: &str = "1.2";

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
        .route("/cloud-cost/breakdown", post(handle_cloud_cost_breakdown))
        .route("/cloud-cost/export", post(handle_cloud_cost_export))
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

    let compiled = match table.table_name {
        "SpanItemV3" => {
            SpanProjectionRouter::new(state.client.database())
                .route_count(&count_req)?
                .compiled
        }
        "LogItemV3" => {
            LogProjectionRouter::new(state.client.database())
                .route_count(&count_req)?
                .compiled
        }
        _ => StatementGenerator::new(table, state.client.database())
            .to_count_statement(&count_req)?,
    };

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
        let retention = now + ChronoDuration::days(state.default_retention_days);
        item.insert(
            "retentionDate".to_string(),
            Value::String(format_clickhouse_datetime(retention)),
        );
    }

    let mut row_val = Value::Object(item);
    let payload = format!("{row_val}\n");
    state
        .client
        .insert_json_each_row_bytes(table.table_name, payload.as_bytes())
        .await?;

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

async fn handle_cloud_cost_breakdown(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, RouteError> {
    let table = schema_table("CloudCostV1")?;
    let caller = headers
        .caller_for(Some(&raw_body), table, OperationKind::Read)
        .await?;

    let safe_body = copy_safe_json_value(&raw_body);
    let body = safe_body.as_object().cloned().unwrap_or_default();

    let (start_day, end_day) = parse_cloud_cost_window(&body, Utc::now())?;
    let by = body
        .get("by")
        .and_then(Value::as_str)
        .unwrap_or("service")
        .trim();
    let tag_key = body.get("tagKey").and_then(Value::as_str).map(str::trim);
    let format = body
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("json")
        .trim()
        .to_lowercase();

    enum BreakdownGroup<'a> {
        Column(&'static str),
        Tag(&'a str),
    }

    let group = match by {
        "service" => BreakdownGroup::Column("service"),
        "region" => BreakdownGroup::Column("region"),
        "account" | "cloudAccountId" => BreakdownGroup::Column("cloudAccountId"),
        "resource" | "resourceId" => BreakdownGroup::Column("resourceId"),
        "tag" => {
            let Some(tk) = tag_key.filter(|s| !s.is_empty()) else {
                return Err(RouteError::from(AnalyticsApiError::BadData(
                    "tagKey is required when breaking down cloud costs by tag.".to_string(),
                )));
            };
            BreakdownGroup::Tag(tk)
        }
        other => {
            return Err(RouteError::from(AnalyticsApiError::BadData(format!(
                "Unsupported cloud cost breakdown dimension: {other}"
            ))));
        }
    };

    let mut scope_query = Map::new();
    if let Some(ids) = parse_optional_uuid_list(body.get("cloudAccountIds"))? {
        scope_query.insert(
            "cloudAccountId".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
    }
    authorize_and_scope_query(&caller, table, OperationKind::Read, &mut scope_query, &[])?;

    let gen = StatementGenerator::new(table, state.client.database());
    let where_stmt = gen.to_where_statement(&scope_query, None)?;

    let mut stmt = Statement::new();
    stmt.push_sql("SELECT ");
    match group {
        BreakdownGroup::Column(col) => {
            stmt.push_sql(col);
        }
        BreakdownGroup::Tag(tk) => {
            stmt.push_sql("tags[");
            stmt.push_text_param(tk, ParamOptions::plain());
            stmt.push_sql("]");
        }
    }
    stmt.push_sql(
        " AS groupKey, sum(billedCost) AS billedCost, sum(effectiveCost) AS effectiveCost FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".CloudCostV1 WHERE TRUE");
    stmt.append(&where_stmt);
    stmt.push_sql(" AND day >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_day));
    stmt.push_sql(" AND day <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_day));
    stmt.push_sql(" GROUP BY groupKey ORDER BY billedCost DESC LIMIT 500");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;

    let mut total_billed = 0.0f64;
    let mut total_effective = 0.0f64;
    let mut items = Vec::with_capacity(rows.len());
    for row in &rows {
        let key = row
            .get("groupKey")
            .and_then(Value::as_str)
            .unwrap_or("(untagged)")
            .to_string();
        let billed = json_as_f64(row.get("billedCost"));
        let effective = json_as_f64(row.get("effectiveCost"));
        total_billed += billed;
        total_effective += effective;
        items.push(json!({
            "key": key,
            "billedCost": billed,
            "effectiveCost": effective,
        }));
    }

    if format == "csv" {
        let cols = vec![
            "key".to_string(),
            "billedCost".to_string(),
            "effectiveCost".to_string(),
        ];
        let csv = rows_to_csv(&cols, &items);
        return Ok(csv_response(
            csv,
            &format!(
                "cloud-costs-{}-{}-{}.csv",
                by,
                start_day.format("%Y-%m-%d"),
                end_day.format("%Y-%m-%d")
            ),
            false,
        ));
    }

    Ok((
        StatusCode::OK,
        Json(json!({
            "by": by,
            "tagKey": tag_key,
            "start": start_day.format("%Y-%m-%d").to_string(),
            "lastDay": end_day.format("%Y-%m-%d").to_string(),
            "totalBilledCost": total_billed,
            "totalEffectiveCost": total_effective,
            "items": items,
        })),
    )
        .into_response())
}

async fn handle_cloud_cost_export(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, RouteError> {
    let table = schema_table("CloudCostV1")?;
    let caller = headers
        .caller_for(Some(&raw_body), table, OperationKind::Read)
        .await?;

    let safe_body = copy_safe_json_value(&raw_body);
    let body = safe_body.as_object().cloned().unwrap_or_default();
    let (start_day, end_day) = parse_cloud_cost_window(&body, Utc::now())?;

    let mut scope_query = Map::new();
    if let Some(ids) = parse_optional_uuid_list(body.get("cloudAccountIds"))? {
        scope_query.insert(
            "cloudAccountId".to_string(),
            json!({ "_type": "Includes", "value": ids }),
        );
    }
    authorize_and_scope_query(&caller, table, OperationKind::Read, &mut scope_query, &[])?;

    let gen = StatementGenerator::new(table, state.client.database());
    let where_stmt = gen.to_where_statement(&scope_query, None)?;

    let mut stmt = Statement::from_sql(
        "SELECT billedCost, effectiveCost, currency, day, provider, service, region, resourceId, resourceName, cloudAccountId, tags FROM ",
    );
    stmt.push_identifier(state.client.database());
    stmt.push_sql(".CloudCostV1 WHERE TRUE");
    stmt.append(&where_stmt);
    stmt.push_sql(" AND day >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(start_day));
    stmt.push_sql(" AND day <= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(end_day));
    stmt.push_sql(" ORDER BY day ASC LIMIT 100000");

    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::export())
        .await?;

    let focus_headers = [
        "BilledCost",
        "EffectiveCost",
        "BillingCurrency",
        "ChargePeriodStart",
        "ChargePeriodEnd",
        "ProviderName",
        "ServiceName",
        "RegionId",
        "ResourceId",
        "ResourceName",
        "SubAccountId",
        "Tags",
    ];
    let mut csv = String::with_capacity(rows.len() * 128 + 256);
    csv.push_str(&focus_headers.join(","));
    csv.push('\n');

    for row in &rows {
        let day_str = row.get("day").and_then(Value::as_str).unwrap_or("");
        let tags_json = row
            .get("tags")
            .map_or_else(|| "{}".to_string(), Value::to_string);
        let fields = [
            value_to_csv_cell(row.get("billedCost")),
            value_to_csv_cell(row.get("effectiveCost")),
            value_to_csv_cell(row.get("currency")),
            day_str.to_string(),
            day_str.to_string(),
            value_to_csv_cell(row.get("provider")),
            value_to_csv_cell(row.get("service")),
            value_to_csv_cell(row.get("region")),
            value_to_csv_cell(row.get("resourceId")),
            value_to_csv_cell(row.get("resourceName")),
            value_to_csv_cell(row.get("cloudAccountId")),
            tags_json,
        ];
        for (idx, cell) in fields.iter().enumerate() {
            if idx > 0 {
                csv.push(',');
            }
            csv.push_str(&escape_csv_field(cell));
        }
        csv.push('\n');
    }

    let filename = format!(
        "cloud-costs-focus-{CLOUD_COST_FOCUS_VERSION}-{}-{}.csv",
        start_day.format("%Y-%m-%d"),
        end_day.format("%Y-%m-%d")
    );
    Ok(csv_response(csv, &filename, true))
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
    // Skip lookup when top_k disables distribution-scalar routing and MVs aren't eligible.
    let mv_possible = req.group_by_attribute_keys.is_empty()
        && req.aggregation_timestamp_column_name == "time"
        && !(req.top_k.is_some() && !req.group_by.is_empty())
        && req.query.contains_key("time");
    if req.top_k.is_some() && !mv_possible {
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

fn parse_cloud_cost_window(
    body: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<(DateTime<Utc>, DateTime<Utc>), AnalyticsApiError> {
    if body.contains_key("startDate") || body.contains_key("endDate") {
        let start = body
            .get("startDate")
            .ok_or_else(|| {
                AnalyticsApiError::BadData(
                    "Send startDate and endDate as dates, such as 2026-11-01 and 2026-11-30."
                        .to_string(),
                )
            })
            .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
        let end = body
            .get("endDate")
            .ok_or_else(|| {
                AnalyticsApiError::BadData(
                    "Send startDate and endDate as dates, such as 2026-11-01 and 2026-11-30."
                        .to_string(),
                )
            })
            .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
        if end < start {
            return Err(AnalyticsApiError::BadData(
                "endDate must be on or after startDate.".to_string(),
            ));
        }
        return Ok((start, end));
    }

    let period = body
        .get("period")
        .and_then(Value::as_str)
        .unwrap_or("last-month")
        .trim()
        .to_lowercase();

    match period.as_str() {
        "this-month" | "month-to-date" => {
            let start = Utc
                .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
                .single()
                .unwrap_or(now);
            Ok((start, now))
        }
        "last-month" => {
            let first_of_this = Utc
                .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
                .single()
                .unwrap_or(now);
            let last_of_prev = first_of_this - ChronoDuration::days(1);
            let first_of_prev = Utc
                .with_ymd_and_hms(last_of_prev.year(), last_of_prev.month(), 1, 0, 0, 0)
                .single()
                .unwrap_or(last_of_prev);
            Ok((first_of_prev, last_of_prev))
        }
        "last-week" => Ok((now - ChronoDuration::days(7), now)),
        "last-30-days" => Ok((now - ChronoDuration::days(30), now)),
        _ => Err(AnalyticsApiError::BadData(
            "Send period as this-month, last-month, last-week or last-30-days, or send startDate and endDate."
                .to_string(),
        )),
    }
}

fn parse_optional_uuid_list(val: Option<&Value>) -> Result<Option<Vec<String>>, AnalyticsApiError> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(arr) = v.as_array() else {
        return Err(AnalyticsApiError::BadData(
            "Send cloudAccountIds as a list of IDs.".to_string(),
        ));
    };
    let mut ids = Vec::with_capacity(arr.len());
    for elem in arr {
        let s = elem.as_str().map(str::trim).unwrap_or("");
        if Uuid::parse_str(s).is_err() {
            return Err(AnalyticsApiError::BadData(
                "Send each of cloudAccountIds as an ID.".to_string(),
            ));
        }
        ids.push(s.to_string());
    }
    Ok(Some(ids))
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

fn json_as_f64(val: Option<&Value>) -> f64 {
    match val {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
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

/// Runs post-authorization analytics query rewrites (`#14251`):
/// - `ResourceEntityFilter`: rewrites `resourceFilters` / `excludedResourceFilters`
///   into `resourceEntityScopes` on `LogItemV3` and `SpanItemV3`.
/// - `HashedAddressSearch`: binds IP address searches to also match the project's
///   keyed `[HASHED:<16 hex>]` tokens on `LogItemV3`, `SpanItemV3`, and `ExceptionItemV3`.
/// - `SecurityWatchlistQueryBinder`: authorizes and binds `OnWatchlist` / `NotOnWatchlist`
///   operators into server-bound `__BoundWatchlist` predicates on `SecurityEventItemV1`.
async fn bind_post_auth_read_query(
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

fn csv_response(csv: String, filename: &str, focus_version: bool) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        focus_version.then_some([("X-FOCUS-Version", CLOUD_COST_FOCUS_VERSION)]),
        csv,
    )
        .into_response()
}
