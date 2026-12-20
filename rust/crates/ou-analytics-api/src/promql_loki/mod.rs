//! Recursive-descent PromQL (`/prometheus/api/v1/*`) and LogQL
//! (`/loki/loki/api/v1/*`) query parsers, parameterized ClickHouse translators,
//! evaluators, and Axum HTTP routers (`PrometheusAPI.ts`, `LokiAPI.ts`).
//!
//! The routes, and the refusals of a caller, are Node's. The engine is this
//! port's own, not a port of Node's (`Utils/PromQL`, `Utils/LogQL`):
//! - its grammar is a subset (no set operators, subqueries or `@`);
//! - its parse errors are worded its own way;
//! - a query it cannot evaluate, or a ClickHouse failure, is answered 500 in
//!   the API's envelope, where Node answers its `execution` errors 422 and
//!   passes other failures to its error handler;
//! - an instant query always answers a vector, where Node answers a range
//!   selector with a matrix;
//! - only one `match[]` selector is read.
//!
//! Porting Node's engine is follow-up work.

mod loki;
mod prom_http;
mod promql_eval;
mod promql_eval_ops;
mod promql_parser;

pub use loki::*;
use prom_http::*;
pub use promql_eval::*;
pub use promql_eval_ops::*;
pub use promql_parser::*;

pub(super) use crate::caller::RequestCaller;
pub(super) use crate::compatible_query_limit::{
    CompatibleQueryApi, CompatibleQueryRefusal, COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
};
pub(super) use crate::scope::TelemetryServiceFilter;
pub(super) use crate::telemetry_api::authorize_guarded_read;
pub(super) use crate::{attach_request_id, unexplained_failure, AnalyticsApiState};
pub(super) use axum::body::Bytes;
pub(super) use axum::extract::{Path, Query as AxumQuery, State};
pub(super) use axum::http::{header, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::get;
pub(super) use axum::{Json, Router};
pub(super) use chrono::{DateTime, Datelike, TimeZone, Timelike, Utc};
pub(super) use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, is_mutable_metric_name,
    parse_datetime_str, ChParamType, ClickHouseError, ParamOptions, QuerySettings, Statement,
};
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, BTreeSet};
pub(super) use std::sync::Arc;

/// Prometheus HTTP API v1 mount prefix.
pub const PROMETHEUS_API_PATH: &str = "/prometheus/api/v1";
/// Loki HTTP API v1 mount prefix.
pub const LOKI_API_PATH: &str = "/loki/loki/api/v1";

/// Loki default line limit.
pub const LOKI_DEFAULT_LIMIT: usize = 100;
/// Loki max line limit (`max_entries_limit_per_query`).
pub const LOKI_MAX_LIMIT: usize = 5_000;

/// Builds the combined PromQL and LogQL Axum router.
pub fn build_promql_loki_router(state: Arc<AnalyticsApiState>) -> Router {
    Router::new()
        // Prometheus API v1
        .route("/prometheus/api/v1/query", get(prom_query).post(prom_query))
        .route(
            "/prometheus/api/v1/query_range",
            get(prom_query_range).post(prom_query_range),
        )
        .route(
            "/prometheus/api/v1/series",
            get(prom_series).post(prom_series),
        )
        .route(
            "/prometheus/api/v1/labels",
            get(prom_labels).post(prom_labels),
        )
        .route(
            "/prometheus/api/v1/label/{labelName}/values",
            get(prom_label_values),
        )
        .route(
            "/prometheus/api/v1/query_exemplars",
            get(prom_query_exemplars).post(prom_query_exemplars),
        )
        .route("/prometheus/api/v1/metadata", get(prom_metadata))
        .route("/prometheus/api/v1/status/buildinfo", get(prom_buildinfo))
        .route("/prometheus/api/v1/rules", get(prom_rules))
        .route("/prometheus/api/v1/alerts", get(prom_alerts))
        // Loki API v1
        .route("/loki/loki/api/v1/query", get(loki_query).post(loki_query))
        .route(
            "/loki/loki/api/v1/query_range",
            get(loki_query_range).post(loki_query_range),
        )
        .route(
            "/loki/loki/api/v1/labels",
            get(loki_labels).post(loki_labels),
        )
        .route("/loki/loki/api/v1/label", get(loki_labels))
        .route(
            "/loki/loki/api/v1/label/{labelName}/values",
            get(loki_label_values),
        )
        .route(
            "/loki/loki/api/v1/series",
            get(loki_series).post(loki_series),
        )
        .route("/loki/loki/api/v1/status/buildinfo", get(loki_buildinfo))
        .with_state(state)
        .layer(axum::middleware::from_fn(attach_request_id))
}
