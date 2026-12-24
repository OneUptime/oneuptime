//! Recursive-descent PromQL (`/prometheus/api/v1/*`) and LogQL
//! (`/loki/loki/api/v1/*`) query parsers, parameterized ClickHouse translators,
//! evaluators, answer cache, and Axum HTTP routers (`PrometheusAPI.ts`, `LokiAPI.ts`).

mod answer_cache;
mod answers;
mod evaluator;
mod label_matchers;
mod label_origins;
mod loki;
mod matcher_sql;
mod metric_catalog;
mod metric_names;
mod metric_rows;
mod metric_sql;
mod prom_http;
mod prom_metadata;
mod promql_eval;
mod promql_eval_ops;
mod promql_parser;
mod quoted;
mod re2;

pub(crate) use answer_cache::SharedAnswers;
use answer_cache::*;
pub use evaluator::{PromqlAnswer, PromqlEvaluator, PromqlExpression, PromqlProblem, PromqlTimes};
pub use label_matchers::compile_label_pattern;
use label_matchers::{
    anchor_promql_regex, pattern_for_clickhouse, CompiledMatcher, GroupedPattern, QueryPatterns,
    SelectorTest,
};
pub use label_origins::{LabelOrigins, SeriesAttributes};
pub use loki::*;
use matcher_sql::append_label_op_sql;
pub(crate) use metric_catalog::StoredMetricsCache;
use metric_names::METRIC_NAME_LABEL;
pub use metric_names::{
    attributes_to_promql_labels, to_promql_label_name, to_promql_metric_name, LabelMap,
};
use prom_http::*;
use prom_metadata::{prom_label_values, prom_labels, prom_metadata, prom_series};
pub use promql_eval::*;
pub use promql_eval_ops::*;
pub use promql_parser::*;

pub(super) use crate::caller::RequestCaller;
pub(super) use crate::compatible_query_limit::{
    CompatibleQueryApi, CompatibleQueryRefusal, Counted, COMPATIBLE_QUERY_TOO_MANY_MESSAGE,
};
pub(super) use crate::scope::TelemetryServiceFilter;
pub(super) use crate::telemetry_api::authorize_guarded_caller;
pub(super) use crate::{
    attach_request_id, unexplained_failure, AnalyticsApiError, AnalyticsApiState,
};
pub(super) use axum::body::Bytes;
pub(super) use axum::extract::{Query as AxumQuery, RawQuery, State};
pub(super) use axum::http::{header, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::get;
pub(super) use axum::{Json, Router};
pub(super) use chrono::{Datelike, TimeZone, Timelike, Utc};
pub(super) use ou_db_ch::{parse_datetime_str, ClickHouseError, ParamOptions, Statement};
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
