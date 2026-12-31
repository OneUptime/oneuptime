//! Production `DataSourceExecutor` (`LiveDataSourceExecutor`) covering:
//! - Built-in project metrics PromQL (`source == None`) via `ou-analytics-api`'s
//!   ClickHouse `MetricItemV3` PromQL engine with Grafana interval macros,
//!   `serviceIds`, and `seriesLabels` narrowing;
//! - SSRF-guarded (`ou_http_kit::ssrf::SsrfPolicy` + pinned direct HTTP/TCP)
//!   external connectors for all 8 DataSource types: Prometheus, Grafana Loki,
//!   Elasticsearch, REST API, ClickHouse, PostgreSQL, MySQL, and Microsoft SQL Server;
//! - Read-only `SqlQueryGuard` with dashboard time-macro interpolation.

mod answer;
mod elasticsearch;
mod prometheus_and_loki;
mod rest_api;
mod rows_read;
mod sql_cells;
mod sql_engines;
mod sql_safety_and_net;
#[cfg(test)]
mod tests;

pub use sql_engines::sanitize_sql_error;
#[cfg(any(test, feature = "testkit"))]
pub use sql_safety_and_net::validate_read_only_sql;
pub use sql_safety_and_net::{apply_sql_time_macros, validate_read_only_sql_for_dialect};
pub(crate) use sql_safety_and_net::{decrypt_custom_headers, resolve_and_validate_url};

use self::answer::Rows;
use self::prometheus_and_loki::{prometheus_data, prometheus_table, prometheus_time_series, Most};
use self::sql_safety_and_net::*;
use crate::state::{
    DataSourceExecutor, DataSourceQueryRequest, DataSourceQueryResult, DataSourceRecord,
    PlatformConfig,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{header, Method, Request};
use http_body_util::BodyExt as _;
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::promql_check::{apply_grafana_interval_macros, default_step_in_seconds};
use ou_analytics_api::promql_loki::{build_promql_loki_router, KnownMetrics};
use ou_analytics_api::scope::{CallerContext, SnappedWindowCache, TelemetryReadScope};
use ou_analytics_api::{AnalyticsApiError, AnalyticsApiState};
use ou_cache::CacheBackend;
use ou_config::js_json::{self, JsValue};
use ou_config::{should_block_private_addresses, DatastoreConfig, EnvSource};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use serde_json::Value;
use sqlx::postgres::PgSslMode;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;

pub(super) const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const SQL_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const DEFAULT_MAX_SERIES: usize = 100;
pub(super) const DEFAULT_MAX_TIME_SERIES_ROWS: usize = 11_000;
pub(super) const DEFAULT_MAX_TABLE_ROWS: usize = 1_000;
pub(super) const ERROR_TEXT_MAX_CHARS: usize = 500;

pub(super) const ALLOWED_SQL_HEAD_KEYWORDS: &[&str] =
    &["SELECT", "WITH", "SHOW", "EXPLAIN", "DESCRIBE", "DESC"];

pub(super) const FORBIDDEN_SQL_KEYWORDS: &[&str] = &[
    "INSERT",
    "UPDATE",
    "DELETE",
    "MERGE",
    "UPSERT",
    "REPLACE",
    "DROP",
    "ALTER",
    "CREATE",
    "TRUNCATE",
    "RENAME",
    "GRANT",
    "REVOKE",
    "EXEC",
    "EXECUTE",
    "CALL",
    "DO",
    "COPY",
    "INTO",
    "SET",
    "LOCK",
    "UNLOCK",
    "PREPARE",
    "DEALLOCATE",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "VACUUM",
    "REINDEX",
    "CLUSTER",
    "CHECKPOINT",
    "LISTEN",
    "NOTIFY",
    "REFRESH",
    "LOAD",
    "HANDLER",
    "OUTFILE",
    "DUMPFILE",
    "SHUTDOWN",
    "KILL",
    "USE",
    "ATTACH",
    "DETACH",
    "OPTIMIZE",
    "BACKUP",
    "RESTORE",
    "DBCC",
    "RECONFIGURE",
    "WAITFOR",
    "OPENQUERY",
    "OPENROWSET",
    "OPENDATASOURCE",
    "OPENXML",
];

// ============================================================================
// LiveDataSourceExecutor
// ============================================================================

/// Production `DataSourceExecutor` backing `/api/data-source/test`,
/// `/api/data-source/query`, and `/api/dashboard/promql-query/{id}`.
#[derive(Clone)]
pub struct LiveDataSourceExecutor {
    clickhouse: Option<ClickHouseClient>,
    /// Where the projects' catalogues of metrics are: a metric's unit, which its name in a query
    /// carries, is told there alone.
    metric_catalogue: Option<PgPool>,
    known_metrics: KnownMetrics,
    ssrf_policy: SsrfPolicy,
    connect_timeout: Duration,
    query_timeout: Duration,
    max_series: usize,
    max_time_series_rows: usize,
    max_table_rows: usize,
}

impl fmt::Debug for LiveDataSourceExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveDataSourceExecutor")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field(
                "allow_private_networks",
                &self.ssrf_policy.allow_private_networks,
            )
            .field("connect_timeout", &self.connect_timeout)
            .field("query_timeout", &self.query_timeout)
            .finish()
    }
}

impl LiveDataSourceExecutor {
    /// Constructs a `LiveDataSourceExecutor` from explicit components.
    pub fn new(clickhouse: Option<ClickHouseClient>, ssrf_policy: SsrfPolicy) -> Self {
        Self {
            clickhouse,
            metric_catalogue: None,
            known_metrics: KnownMetrics::default(),
            ssrf_policy,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            query_timeout: DEFAULT_QUERY_TIMEOUT,
            max_series: DEFAULT_MAX_SERIES,
            max_time_series_rows: DEFAULT_MAX_TIME_SERIES_ROWS,
            max_table_rows: DEFAULT_MAX_TABLE_ROWS,
        }
    }

    /// Constructs a `LiveDataSourceExecutor` for a live server from
    /// [`PlatformConfig`] and `env` (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`,
    /// `BILLING_ENABLED`, and ClickHouse settings).
    pub fn from_config_and_env(config: &PlatformConfig, env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let block_private =
            should_block_private_addresses(env, config.is_billing_enabled, &mut warnings);
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        let ssrf_policy = SsrfPolicy::egress(block_private);

        let ch_config = config.clickhouse.clone().or_else(|| {
            let has_ch_env = env.get_non_empty("CLICKHOUSE_HOST").is_some()
                || env.get_non_empty("CLICKHOUSE_PORT").is_some()
                || env.get_non_empty("CLICKHOUSE_DATABASE").is_some();
            has_ch_env.then(|| {
                let ds = DatastoreConfig::from_env(env);
                clickhouse_config_from_settings(&ds.clickhouse)
            })
        });
        let clickhouse = ch_config.and_then(|cfg| ClickHouseClient::new(cfg).ok());

        Self::new(clickhouse, ssrf_policy)
    }

    /// Overrides the SSRF egress policy (used by integration tests pointing at local mock servers).
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.ssrf_policy = ssrf_policy;
        self
    }

    /// Overrides the ClickHouse client used for built-in project metrics PromQL.
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Finds the project's own metrics by the names their catalogue in `pool` gives them, as the
    /// Metrics page does, and keeps the names it does not list in `cache`.
    pub fn with_metric_names(mut self, pool: Option<PgPool>, cache: Arc<dyn CacheBackend>) -> Self {
        self.metric_catalogue = pool;
        self.known_metrics = KnownMetrics::kept_in(SnappedWindowCache::new(cache));
        self
    }

    /// How many rows of a query its answer has at most.
    fn most_rows(&self, req: &DataSourceQueryRequest<'_>) -> usize {
        if is_table(req) {
            self.max_table_rows
        } else {
            self.max_time_series_rows
        }
    }

    /// How much a chart of labeled series draws.
    fn most_of_a_chart(&self) -> Most {
        Most {
            series: self.max_series,
            points: self.max_time_series_rows,
        }
    }
}

fn is_table(req: &DataSourceQueryRequest<'_>) -> bool {
    req.result_kind.eq_ignore_ascii_case("Table")
}

/// The answer to `req`, with what its widget reads.
fn answer_to(req: &DataSourceQueryRequest<'_>, result: JsValue) -> DataSourceQueryResult {
    let result_kind = if is_table(req) { "Table" } else { "TimeSeries" };
    DataSourceQueryResult {
        result_kind: result_kind.to_string(),
        result,
        narrowed_service_ids: req.service_ids.map(<[String]>::to_vec),
        narrowed_series_labels: req.series_labels.cloned(),
    }
}

/// The answer to `req`, of a query of rows.
fn answer_of_rows(
    req: &DataSourceQueryRequest<'_>,
    rows: Rows,
) -> Result<DataSourceQueryResult, String> {
    let result = if is_table(req) {
        rows.into_table()
    } else {
        rows.into_time_series()?
    };
    Ok(answer_to(req, result))
}

/// Converts `ou_config::ClickHouseSettings` into `ou_db_ch::ClickHouseConfig`.
pub fn clickhouse_config_from_settings(
    settings: &ou_config::ClickHouseSettings,
) -> ClickHouseConfig {
    let mut cfg = ClickHouseConfig::new(settings.url.clone());
    cfg.database = settings.database.clone();
    cfg.username = settings.username.clone();
    cfg.password = settings.password.clone();
    cfg.tls_ca_pem = settings.tls.as_ref().map(|t| t.ca_pem.clone());
    cfg.tls_client_pem = settings.tls.as_ref().and_then(|t| t.client_pem.clone());
    cfg
}

#[async_trait]
impl DataSourceExecutor for LiveDataSourceExecutor {
    async fn test_connection(&self, source: &DataSourceRecord) -> Result<(), String> {
        match normalize_data_source_type(&source.data_source_type) {
            NormalizedDataSourceType::Prometheus => self.test_prometheus(source).await,
            NormalizedDataSourceType::Loki => self.test_loki(source).await,
            NormalizedDataSourceType::Elasticsearch => self.test_elasticsearch(source).await,
            NormalizedDataSourceType::RestApi => self.test_rest_api(source).await,
            NormalizedDataSourceType::ClickHouse => self.test_clickhouse(source).await,
            NormalizedDataSourceType::PostgreSql => self.test_postgres(source).await,
            NormalizedDataSourceType::MySql => self.test_mysql(source).await,
            NormalizedDataSourceType::SqlServer => self.test_sql_server(source).await,
            NormalizedDataSourceType::Unknown(other) => Err(format!(
                "No connector is registered for data source type: {other}"
            )),
        }
    }

    async fn execute_query(
        &self,
        req: DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        match req.source {
            None => self.execute_project_metrics_promql(&req).await,
            Some(source) => match normalize_data_source_type(&source.data_source_type) {
                NormalizedDataSourceType::Prometheus => self.query_prometheus(source, &req).await,
                NormalizedDataSourceType::Loki => self.query_loki(source, &req).await,
                NormalizedDataSourceType::Elasticsearch => {
                    self.query_elasticsearch(source, &req).await
                }
                NormalizedDataSourceType::RestApi => self.query_rest_api(source, &req).await,
                NormalizedDataSourceType::ClickHouse => self.query_clickhouse(source, &req).await,
                NormalizedDataSourceType::PostgreSql => self.query_postgres(source, &req).await,
                NormalizedDataSourceType::MySql => self.query_mysql(source, &req).await,
                NormalizedDataSourceType::SqlServer => self.query_sql_server(source, &req).await,
                NormalizedDataSourceType::Unknown(other) => Err(format!(
                    "No connector is registered for data source type: {other}"
                )),
            },
        }
    }
}

/// How a PostgreSQL data source is connected to: with SSL on, its server's certificate is
/// checked, its name included, unless the data source's settings switch that off
/// (`PostgresConnector.buildClientConfig`).
pub(super) fn postgres_ssl_mode(additional_options: Option<&Value>) -> PgSslMode {
    let is_enabled = option_bool(additional_options, "sslEnabled").unwrap_or(false);
    let is_certificate_checked =
        option_bool(additional_options, "sslRejectUnauthorized").unwrap_or(true);
    match (is_enabled, is_certificate_checked) {
        (true, true) => PgSslMode::VerifyFull,
        (true, false) => PgSslMode::Require,
        (false, _) => PgSslMode::Prefer,
    }
}

pub(super) enum NormalizedDataSourceType<'a> {
    Prometheus,
    Loki,
    Elasticsearch,
    RestApi,
    ClickHouse,
    PostgreSql,
    MySql,
    SqlServer,
    Unknown(&'a str),
}

pub(super) fn normalize_data_source_type(raw: &str) -> NormalizedDataSourceType<'_> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "prometheus" => NormalizedDataSourceType::Prometheus,
        "loki" | "grafana loki" => NormalizedDataSourceType::Loki,
        "elasticsearch" | "opensearch" => NormalizedDataSourceType::Elasticsearch,
        "rest api" | "restapi" | "rest" => NormalizedDataSourceType::RestApi,
        "clickhouse" => NormalizedDataSourceType::ClickHouse,
        "postgresql" | "postgres" => NormalizedDataSourceType::PostgreSql,
        "mysql" | "mariadb" => NormalizedDataSourceType::MySql,
        "microsoft sql server" | "sql server" | "sqlserver" | "mssql" => {
            NormalizedDataSourceType::SqlServer
        }
        _ => NormalizedDataSourceType::Unknown(raw),
    }
}

// ============================================================================
// Built-in Project Metrics PromQL (`ou-analytics-api` over ClickHouse)
// ============================================================================

/// The services a request's caller may read, which the route worked out
/// ([`DataSourceQueryRequest`]), as the analytics API's caller: a role that reads every
/// metric, narrowed to those services.
pub(super) struct ProjectPromCallerResolver {
    pub(super) project_id: String,
    pub(super) scope: TelemetryReadScope,
}

#[async_trait]
impl CallerResolver for ProjectPromCallerResolver {
    async fn resolve_caller(
        &self,
        _request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        Ok(CallerContext {
            tenant_id: Some(self.project_id.clone()),
            user_id: Some("platform-promql".to_string()),
            permissions: BTreeSet::from(["ProjectOwner".to_string()]),
            readable_resource_ids: self.scope.readable_ids.clone(),
            blocked_resource_ids: self.scope.blocked_ids.clone(),
            ..CallerContext::default()
        })
    }
}

impl LiveDataSourceExecutor {
    pub(super) async fn execute_project_metrics_promql(
        &self,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let ch = self.clickhouse.as_ref().ok_or_else(|| {
            "Analytics ClickHouse datastore is not configured for project metrics queries."
                .to_string()
        })?;
        if req.project_id.trim().is_empty() {
            return Err(
                "This request names no project. Open the dashboard from its project, and try again."
                    .to_string(),
            );
        }

        let step_secs = req
            .step_in_seconds
            .unwrap_or_else(|| default_step_in_seconds(req.start_date, req.end_date));
        let scope = TelemetryReadScope {
            readable_ids: req.service_ids.map(<[String]>::to_vec),
            blocked_ids: req
                .excluded_service_ids
                .map(<[String]>::to_vec)
                .unwrap_or_default(),
        };
        let resolver = Arc::new(ProjectPromCallerResolver {
            project_id: req.project_id.to_string(),
            scope: scope.clone(),
        });
        let mut api_state = AnalyticsApiState::new(ch.clone(), resolver)
            .with_known_metrics(self.known_metrics.clone());
        if let Some(pool) = &self.metric_catalogue {
            api_state = api_state.with_pg_pool(pool.clone());
        }
        let api_state = Arc::new(api_state);
        let time = (req.start_date, req.end_date);
        let filter = scope.to_service_filter(None, None);
        let query = api_state
            .fill_in_grafana_macros(req.project_id, &filter, req.query, time, step_secs)
            .await;
        let router = build_promql_loki_router(api_state);

        let is_table = is_table(req);
        let (path, form_pairs): (&str, Vec<(&str, String)>) = if is_table {
            (
                "/prometheus/api/v1/query",
                vec![
                    ("query", query),
                    ("time", format_unix_seconds(req.end_date)),
                ],
            )
        } else {
            (
                "/prometheus/api/v1/query_range",
                vec![
                    ("query", query),
                    ("start", format_unix_seconds(req.start_date)),
                    ("end", format_unix_seconds(req.end_date)),
                    ("step", format!("{step_secs}s")),
                ],
            )
        };

        let form_body = encode_form_pairs(&form_pairs);
        let http_req = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form_body))
            .map_err(|err| format!("Failed to build PromQL request: {err}"))?;

        let response = tokio::time::timeout(self.query_timeout, router.oneshot(http_req))
            .await
            .map_err(|_| "PromQL query timed out.".to_string())?
            .map_err(|err| format!("PromQL router error: {err}"))?;

        let status = response.status();
        let body_bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|err| format!("Failed to read PromQL response: {err}"))?
            .to_bytes();
        let parsed: JsValue = js_json::from_slice(&body_bytes).map_err(|_| {
            format!(
                "Project metrics query returned HTTP {} with non-JSON body.",
                status.as_u16()
            )
        })?;

        if !status.is_success() {
            let msg = parsed
                .get("error")
                .or_else(|| parsed.get("message"))
                .and_then(JsValue::as_str)
                .unwrap_or("Project metrics query failed.");
            return Err(truncate_chars(msg, ERROR_TEXT_MAX_CHARS));
        }

        let data = prometheus_data(&parsed)?;
        let result = if is_table {
            prometheus_table(data, self.max_table_rows)?
        } else {
            prometheus_time_series(data, req.series_labels, self.most_of_a_chart())?
        };
        Ok(answer_to(req, result))
    }
}
