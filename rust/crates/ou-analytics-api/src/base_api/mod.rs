//! Generic `BaseAnalyticsAPI` Axum router factory mounting all 15 ClickHouse
//! CRUD analytics models from `ou-schema-ir`, plus `AuditLog` and `CloudCost`
//! subclass extensions (`BaseAnalyticsAPI.ts`, `AuditLogAPI.ts`, `CloudCostAPI.ts`).

mod aggregate;
mod handlers;
mod helpers;
#[cfg(test)]
mod tests;

pub use aggregate::answer_aggregate;
pub(crate) use handlers::compile_count;
use handlers::*;
use helpers::*;
pub(crate) use helpers::{bind_post_auth_read_query, find_as_caller, schema_table};
pub use helpers::{
    escape_csv_field, format_aggregate_timestamp, parse_sort_terms, rows_to_csv,
    serialize_analytics_row_for_wire,
};

pub(super) use crate::audit_log_access::{
    get_types_read_in_full, hold_entries_to_reader, interaction_props_for_caller,
    normalize_audit_log_changes, read_related_record_names_for_held_entry, reads_everything,
    with_audit_log_resource_type_spellings, AuditLogHiddenReads, AUDIT_LOG_CHANGES_COLUMN,
    AUDIT_LOG_CREATE_REFUSED_MESSAGE, AUDIT_LOG_NAME_COLUMN, COLUMNS_AN_ENTRY_IS_HELD_BY,
};
pub(super) use crate::caller::RequestCaller;
pub(super) use crate::cloud_cost::by_tag::by_one_tag;
pub(super) use crate::created_row_values::{read_created_row, refused_row};
pub(super) use crate::hashed_address::{bind_query_for_hashed_addresses, HashedAddressSignal};
pub(super) use crate::pprof::hydrate_profile_sample_rows;
pub(super) use crate::query_rewrites::{bind_security_watchlists, rewrite_resource_entity_filters};
pub(super) use crate::scope::{
    authorize_and_scope_query, authorize_and_scope_query_with_columns, check_create_row_scope,
    denied_columns_for_table, extract_query_columns, held_permissions_for_caller,
    owned_through_for_table, CallerContext, CheckedColumns, OperationKind, SnappedWindowBucket,
    SnappedWindowCache,
};
pub(super) use crate::{AnalyticsApiError, AnalyticsApiState, RouteError};
pub(super) use axum::extract::{Path, Query as AxumQuery, State};
pub(super) use axum::http::{header, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::{get, post, put};
pub(super) use axum::{Json, Router};
pub(super) use chrono::{Duration as ChronoDuration, NaiveDateTime, SecondsFormat, Utc};
pub(super) use ou_base_api::WithText;
pub(super) use ou_cache::CacheBackend;
pub(super) use ou_db_ch::{
    count_in_answer, format_clickhouse_datetime, is_mutable_metric_name, parse_datetime_value,
    wire_value_to_string, AggregateRequest, AggregationInterval, AggregationType, ClickHouseClient,
    ClickHouseError, CompiledQuery, CountRequest, FindRequest, LogProjectionRouter,
    MetricRollupRouter, MetricRoutingHints, QuerySettings, SortOrder, SpanProjectionRouter,
    StatementGenerator, TopKConfig, DISTRIBUTION_POINT_TYPES,
};
pub(super) use ou_db_pg::InteractionProps;
pub(super) use ou_model_hooks::metric_name::stored_metric_name;
pub(super) use ou_schema_ir::{ch_tables, find_ch_table, ChTableDescriptor};
pub(super) use ou_wire::{
    copy_safe_json_value, order_as_written, ListData, DEFAULT_LIMIT, LIMIT_PER_PROJECT,
};
pub(super) use serde::Deserialize;
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, BTreeSet};
pub(super) use std::sync::Arc;
pub(super) use std::time::Duration;
pub(super) use uuid::Uuid;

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
                          body: WithText<Option<Json<Value>>>| async move {
                        handle_get_list(st, table_ref, headers, params.0, body).await
                    }
                })
                .get({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, params: AxumQuery<ListQueryParams>| async move {
                        handle_get_list(st, table_ref, headers, params.0, WithText::default()).await
                    }
                }),
            )
            .route(
                &format!("{path}/aggregate"),
                post({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller, body: WithText<Option<Json<Value>>>| async move {
                        handle_aggregate(st, table_ref, headers, body).await
                    }
                })
                .get({
                    let st = Arc::clone(&state);
                    move |headers: RequestCaller| async move {
                        handle_aggregate(st, table_ref, headers, WithText::default()).await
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
