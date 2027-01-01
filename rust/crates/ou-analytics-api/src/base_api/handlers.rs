//! HTTP CRUD, aggregate, count, and AuditLog handlers for `BaseAnalyticsAPI`.

use super::*;
use axum::http::HeaderValue;
use ou_db_ch::insert_partitions::day_column;
use ou_telemetry::past_days::open_past_days;
use ou_wire::ExceptionCode;

// ============================================================================
// Core CRUD & Aggregate Handlers
// ============================================================================

pub(super) async fn handle_get_list(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    params: ListQueryParams,
    WithText(raw_body, text): WithText<Option<Json<Value>>>,
) -> Result<Response, RouteError> {
    let raw_body = raw_body.map(|Json(body)| body);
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
    let mut sort = parse_sort_terms(body_obj.and_then(|o| o.get("sort")))?;
    order_as_written(&mut sort, &text, &["sort"]);

    let query_cols = extract_query_columns(&query);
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
                ListData::new(Vec::new(), 0, skip, limit).with_has_more(false);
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

    // An empty first page is an empty list. A later one lies past the end, wherever that is.
    let count_past_the_end = (skip > 0).then(|| CountRequest {
        query: query.clone(),
        group_by: group_by.clone(),
        exact: true,
    });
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
        hydrate_profile_sample_rows(&state.client, caller.tenant_id.as_deref(), &mut rows).await?;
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

    // A page has seen every row up to its last, and one more when others follow. A page past the
    // end has seen none, so they are counted: whoever asked for it learns where the list ends.
    let count = match count_past_the_end.filter(|_| rows.is_empty() && !has_more) {
        Some(request) => count_rows(&state, table, &request).await?,
        None => skip
            .saturating_add(rows.len() as u64)
            .saturating_add(u64::from(has_more)),
    };
    let list_data = ListData::new(rows, count, skip, limit).with_has_more(has_more);
    Ok((StatusCode::OK, Json(list_data)).into_response())
}

pub(super) async fn handle_aggregate(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    WithText(raw_body, text): WithText<Option<Json<Value>>>,
) -> Result<Response, RouteError> {
    let raw_body = raw_body.map(|Json(body)| body);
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
    order_as_written(&mut req.sort, &text, &["aggregateBy", "sort"]);

    // Server-side limit clamp (<= LIMIT_PER_PROJECT) before cache key computation
    if req.limit > LIMIT_PER_PROJECT {
        req.limit = LIMIT_PER_PROJECT;
    }
    reads_original_occurrences(table, &mut req.query);
    if table.table_name == "AuditLogV2" {
        with_audit_log_resource_type_spellings(&mut req.query);
    }

    let query_cols = extract_query_columns(&req.query);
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
        )
        .with_column(&req.aggregation_timestamp_column_name);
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

    let answer = answer_aggregate(
        &state.client,
        &state.cache,
        table,
        caller.tenant_id.as_deref(),
        req,
    )
    .await?;
    Ok((StatusCode::OK, Json(answer)).into_response())
}

pub(super) async fn handle_count(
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

    let query_cols = extract_query_columns(&query);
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

    let count = count_rows(&state, table, &count_req).await?;
    Ok((StatusCode::OK, Json(json!({ "count": count }))).into_response())
}

/// How many rows of `table` match `request`, whose query is held to its reader already.
async fn count_rows(
    state: &AnalyticsApiState,
    table: &ChTableDescriptor,
    request: &CountRequest,
) -> Result<u64, RouteError> {
    let compiled = compile_count(table, state.client.database(), request)?;
    let rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    Ok(count_in_answer(&rows).unwrap_or(0))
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

pub(super) async fn handle_get_item(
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
        .await?;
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

pub(super) async fn handle_create_item(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    raw_body: Value,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(Some(&raw_body), table, OperationKind::Create)
        .await?;
    if let Some(refusal) = state.refusal_of_write(&caller, table.table_name).await {
        return Ok(refusal);
    }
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

    // Every model with a CRUD path has an `_id` and a `createdAt`
    // (`AnalyticsBaseModel`): the row keeps an id it was sent with, and its
    // creation time is the server's, whatever was sent (`sanitizeCreate`).
    let has_id = item
        .get("_id")
        .is_some_and(|id| !id.is_null() && id.as_str() != Some(""));
    if !has_id {
        item.insert("_id".to_string(), Value::String(Uuid::now_v7().to_string()));
    }
    let now = Utc::now();
    item.insert(
        "createdAt".to_string(),
        Value::String(format_clickhouse_datetime(now)),
    );

    // From here on the row is what is stored, and each check and column worked out reads that.
    let mut item = read_created_row(table, item)?;
    check_create_row_scope(&caller, table, &item)?;
    if let Some(refusal) = refusal_of_past_day(table, &item) {
        return Ok(refusal);
    }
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
    if let Some(pool) = state.pg_pool() {
        crate::created_rows::tell_of_created_row(pool, table.table_name, &row_val).await?;
    }
    let payload = format!("{row_val}\n");
    state
        .client
        .insert_json_each_row_bytes(table.table_name, payload.as_bytes())
        .await
        .map_err(|error| refused_row(table, error))?;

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

/// The refusal of a row of a day long past, while its project sent rows of too many of them: each
/// of these makes ClickHouse a part of its own.
fn refusal_of_past_day(
    table: &'static ChTableDescriptor,
    row: &Map<String, Value>,
) -> Option<Response> {
    let time = row.get(day_column(table.table_name)?)?.as_str()?;
    let project_id = row.get("projectId")?.as_str()?;
    let refusal = open_past_days(project_id, [(table.table_name, time)]).err()?;
    let code = ExceptionCode::TooManyRequestsException;
    let error = AnalyticsApiError::Refused(code, refusal.to_string());
    let mut answer = RouteError::from(error).into_response();
    let seconds = HeaderValue::from(refusal.seconds);
    answer.headers_mut().insert(header::RETRY_AFTER, seconds);
    Some(answer)
}

pub(super) async fn handle_update_item(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    id: String,
    raw_body: Value,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(Some(&raw_body), table, OperationKind::Update)
        .await?;
    if let Some(refusal) = state.refusal_of_write(&caller, table.table_name).await {
        return Ok(refusal);
    }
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
    let stmt = gen.to_update_statement(&write_query, &data, state.clickhouse_cluster())?;
    state
        .client
        .execute_statement(&stmt, &QuerySettings::default())
        .await?;

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

pub(super) async fn handle_delete_item(
    state: Arc<AnalyticsApiState>,
    table: &'static ChTableDescriptor,
    headers: RequestCaller,
    id: String,
) -> Result<Response, RouteError> {
    let caller = headers
        .caller_for(None, table, OperationKind::Delete)
        .await?;
    if let Some(refusal) = state.refusal_of_write(&caller, table.table_name).await {
        return Ok(refusal);
    }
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
    let del_stmts = gen.to_delete_statements(&write_query, state.clickhouse_cluster())?;
    state
        .client
        .execute_row_deletion(&del_stmts, &QuerySettings::default())
        .await?;

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// Checks whether a row exists under the write scope; if absent, distinguishes
/// `404` (not readable at all) from `422` (readable, but caller may not modify it).
pub(super) async fn ensure_row_reachable_for_write(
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

pub(super) async fn handle_audit_log_related_record_names(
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
