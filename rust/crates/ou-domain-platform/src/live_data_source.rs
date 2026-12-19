//! Production `DataSourceExecutor` (`LiveDataSourceExecutor`) covering:
//! - Built-in project metrics PromQL (`source == None`) via `ou-analytics-api`'s
//!   ClickHouse `MetricItemV3` PromQL engine with Grafana interval macros,
//!   `serviceIds`, and `seriesLabels` narrowing;
//! - SSRF-guarded (`ou_http_kit::ssrf::SsrfPolicy` + pinned direct HTTP/TCP)
//!   external connectors for all 8 DataSource types: Prometheus, Grafana Loki,
//!   Elasticsearch, REST API, ClickHouse, PostgreSQL, MySQL, and Microsoft SQL Server;
//! - Read-only `SqlQueryGuard` with dashboard time-macro interpolation.

use crate::state::{
    DataSourceExecutor, DataSourceQueryRequest, DataSourceQueryResult, DataSourceRecord,
    PlatformConfig,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, Request};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use futures::TryStreamExt as _;
use http_body_util::BodyExt as _;
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::promql_loki::build_promql_loki_router;
use ou_analytics_api::scope::CallerContext;
use ou_analytics_api::{AnalyticsApiError, AnalyticsApiState};
use ou_config::{DatastoreConfig, EnvSource};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use serde_json::{json, Map, Value};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions, PgSslMode};
use sqlx::{Column as _, ConnectOptions as _, Connection as _, Executor as _, Row, TypeInfo as _};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tiberius::{
    AuthMethod, Client, ColumnData, Config as TdsConfig, EncryptionLevel, FromSql as _,
    Row as TdsRow,
};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};
use tower::ServiceExt as _;
use url::Url;

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_QUERY_TIMEOUT: Duration = Duration::from_secs(30);
const SQL_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_MAX_SERIES: usize = 100;
const DEFAULT_MAX_TIME_SERIES_ROWS: usize = 10_000;
const DEFAULT_MAX_TABLE_ROWS: usize = 1_000;
const DEFAULT_MAX_TABLE_COLUMNS: usize = 50;
const ERROR_TEXT_MAX_CHARS: usize = 500;
const TARGET_STEP_POINTS: i64 = 250;

const ALLOWED_SQL_HEAD_KEYWORDS: &[&str] =
    &["SELECT", "WITH", "SHOW", "EXPLAIN", "DESCRIBE", "DESC"];

const FORBIDDEN_SQL_KEYWORDS: &[&str] = &[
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
        let block_private = env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            config.is_billing_enabled,
            false,
            &mut warnings,
        );
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        let ssrf_policy = SsrfPolicy {
            allow_private_networks: !block_private,
            ..SsrfPolicy::default()
        };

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
fn postgres_ssl_mode(additional_options: Option<&Value>) -> PgSslMode {
    let is_enabled = option_bool(additional_options, "sslEnabled").unwrap_or(false);
    let is_certificate_checked =
        option_bool(additional_options, "sslRejectUnauthorized").unwrap_or(true);
    match (is_enabled, is_certificate_checked) {
        (true, true) => PgSslMode::VerifyFull,
        (true, false) => PgSslMode::Require,
        (false, _) => PgSslMode::Prefer,
    }
}

enum NormalizedDataSourceType<'a> {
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

fn normalize_data_source_type(raw: &str) -> NormalizedDataSourceType<'_> {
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
struct ProjectPromCallerResolver {
    project_id: String,
    service_ids: Option<Vec<String>>,
    excluded_service_ids: Vec<String>,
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
            readable_resource_ids: self.service_ids.clone(),
            blocked_resource_ids: self.excluded_service_ids.clone(),
            ..CallerContext::default()
        })
    }
}

impl LiveDataSourceExecutor {
    async fn execute_project_metrics_promql(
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
        let query =
            apply_grafana_interval_macros(req.query, req.start_date, req.end_date, step_secs);

        let resolver = Arc::new(ProjectPromCallerResolver {
            project_id: req.project_id.to_string(),
            service_ids: req.service_ids.map(|ids| ids.to_vec()),
            excluded_service_ids: req
                .excluded_service_ids
                .map(|ids| ids.to_vec())
                .unwrap_or_default(),
        });
        let api_state = Arc::new(AnalyticsApiState::new(ch.clone(), resolver));
        let router = build_promql_loki_router(api_state);

        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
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
        let parsed: Value = serde_json::from_slice(&body_bytes).map_err(|_| {
            format!(
                "Project metrics query returned HTTP {} with non-JSON body.",
                status.as_u16()
            )
        })?;

        if !status.is_success() {
            let msg = parsed
                .get("error")
                .or_else(|| parsed.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Project metrics query failed.");
            return Err(truncate_chars(msg, ERROR_TEXT_MAX_CHARS));
        }

        let data = assert_prometheus_success(&parsed)?;
        let shaped = if is_table {
            parse_prometheus_instant_table(data, req.series_labels, self.max_table_rows)?
        } else {
            parse_prometheus_range_series(
                data,
                req.series_labels,
                self.max_series,
                self.max_time_series_rows,
            )?
        };

        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }
}

// ============================================================================
// External Connectors: Prometheus, Loki, Elasticsearch, REST API, ClickHouse, Postgres
// ============================================================================

impl LiveDataSourceExecutor {
    async fn send_pinned(
        &self,
        source: &DataSourceRecord,
        method: Method,
        url: &str,
        extra_headers: &[(&str, &str)],
        body: Option<Bytes>,
        timeout: Duration,
    ) -> Result<(u16, Bytes), String> {
        self.send_pinned_with_auth(source, method, url, extra_headers, body, timeout, true)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_pinned_with_auth(
        &self,
        source: &DataSourceRecord,
        method: Method,
        url: &str,
        extra_headers: &[(&str, &str)],
        body: Option<Bytes>,
        timeout: Duration,
        include_default_auth: bool,
    ) -> Result<(u16, Bytes), String> {
        let (_parsed_url, resolved_ips) = resolve_and_validate_url(url, &self.ssrf_policy).await?;
        let mut headers = if include_default_auth {
            build_auth_headers(source)?
        } else {
            build_custom_headers_only(source)?
        };
        for (name, value) in extra_headers {
            let hname = HeaderName::from_bytes(name.as_bytes())
                .map_err(|err| format!("Invalid header name {name:?}: {err}"))?;
            let hval = HeaderValue::from_str(value)
                .map_err(|err| format!("Invalid header value for {name:?}: {err}"))?;
            headers.insert(hname, hval);
        }
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let resp = tokio::time::timeout(
            timeout,
            send_pinned_request_direct(
                &self.ssrf_policy,
                &retry,
                method,
                url,
                resolved_ips,
                headers,
                body,
            ),
        )
        .await
        .map_err(|_| "Request to data source timed out.".to_string())?
        .map_err(|err| format!("Data source request failed: {err}"))?;
        Ok((resp.status.as_u16(), resp.body))
    }

    // -- Prometheus ---------------------------------------------------------

    async fn test_prometheus(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Prometheus")?;
        let url = build_url_with_query(&base, "/api/v1/query", &[("query", "1".to_string())]);
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(status, &body, "Prometheus")?;
        let json: Value = serde_json::from_slice(&body)
            .map_err(|_| "Prometheus returned non-JSON response.".to_string())?;
        let _ = assert_prometheus_success(&json)?;
        Ok(())
    }

    async fn query_prometheus(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let base = required_http_url(source, "Prometheus")?;
        let step_secs = req
            .step_in_seconds
            .unwrap_or_else(|| default_step_in_seconds(req.start_date, req.end_date));
        let query =
            apply_grafana_interval_macros(req.query, req.start_date, req.end_date, step_secs);
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let url = if is_table {
            build_url_with_query(
                &base,
                "/api/v1/query",
                &[
                    ("query", query),
                    ("time", format_unix_seconds(req.end_date)),
                ],
            )
        } else {
            build_url_with_query(
                &base,
                "/api/v1/query_range",
                &[
                    ("query", query),
                    ("start", format_unix_seconds(req.start_date)),
                    ("end", format_unix_seconds(req.end_date)),
                    ("step", format!("{step_secs}s")),
                ],
            )
        };
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.query_timeout)
            .await?;
        ensure_http_ok(status, &body, "Prometheus")?;
        let parsed: Value = serde_json::from_slice(&body)
            .map_err(|_| "Prometheus returned non-JSON response.".to_string())?;
        let data = assert_prometheus_success(&parsed)?;
        let shaped = if is_table {
            parse_prometheus_instant_table(data, req.series_labels, self.max_table_rows)?
        } else {
            parse_prometheus_range_series(
                data,
                req.series_labels,
                self.max_series,
                self.max_time_series_rows,
            )?
        };
        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }

    // -- Grafana Loki -------------------------------------------------------

    async fn test_loki(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Loki")?;
        let url = build_url_with_query(&base, "/loki/api/v1/labels", &[]);
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(status, &body, "Loki")?;
        Ok(())
    }

    async fn query_loki(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let base = required_http_url(source, "Loki")?;
        let step_secs = req
            .step_in_seconds
            .unwrap_or_else(|| default_step_in_seconds(req.start_date, req.end_date));
        let start_ns = to_unix_nanoseconds(req.start_date);
        let end_ns = to_unix_nanoseconds(req.end_date);
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let mut params = vec![
            ("query", req.query.to_string()),
            ("start", start_ns),
            ("end", end_ns),
        ];
        if is_table {
            params.push(("limit", self.max_table_rows.to_string()));
        } else {
            params.push(("step", format!("{step_secs}s")));
        }
        let url = build_url_with_query(&base, "/loki/api/v1/query_range", &params);
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.query_timeout)
            .await?;
        ensure_http_ok(status, &body, "Loki")?;
        let parsed: Value = serde_json::from_slice(&body)
            .map_err(|_| "Loki returned non-JSON response.".to_string())?;
        let data = assert_prometheus_success(&parsed)?;
        let result_type = data
            .get("resultType")
            .and_then(Value::as_str)
            .unwrap_or_default();

        let shaped = if is_table {
            if result_type == "streams" {
                parse_loki_streams_table(data, self.max_table_rows)?
            } else {
                parse_prometheus_instant_table(data, req.series_labels, self.max_table_rows)?
            }
        } else {
            if result_type == "streams" {
                return Err(
                    "Loki returned raw log streams. Use a LogQL metric query (such as count_over_time or rate) for charts, or switch the widget to Table."
                        .to_string(),
                );
            }
            parse_prometheus_range_series(
                data,
                req.series_labels,
                self.max_series,
                self.max_time_series_rows,
            )?
        };
        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }

    // -- Elasticsearch ------------------------------------------------------

    async fn test_elasticsearch(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Elasticsearch")?;
        let url = format!("{}/", base.trim_end_matches('/'));
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(status, &body, "Elasticsearch")?;
        Ok(())
    }

    async fn query_elasticsearch(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let base = required_http_url(source, "Elasticsearch")?;
        let expanded = apply_elasticsearch_time_macros(req.query, req.start_date, req.end_date);
        let dsl: Value = serde_json::from_str(&expanded)
            .map_err(|err| format!("Elasticsearch query must be valid JSON Query DSL: {err}"))?;
        if !dsl.is_object() {
            return Err("Elasticsearch query must be a JSON object.".to_string());
        }

        let index = source
            .additional_options
            .as_ref()
            .and_then(|opts| opts.get("elasticsearchIndex"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let search_path = match index {
            Some(idx) => format!("/{}/_search", idx.trim_matches('/')),
            None => "/_search".to_string(),
        };
        let url = format!("{}{}", base.trim_end_matches('/'), search_path);
        let payload = Bytes::from(dsl.to_string());
        let (status, body) = self
            .send_pinned(
                source,
                Method::POST,
                &url,
                &[("content-type", "application/json")],
                Some(payload),
                self.query_timeout,
            )
            .await?;
        ensure_http_ok(status, &body, "Elasticsearch")?;
        let parsed: Value = serde_json::from_slice(&body)
            .map_err(|_| "Elasticsearch returned non-JSON response.".to_string())?;
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let shaped = if is_table {
            parse_elasticsearch_table(&parsed, self.max_table_rows)
        } else {
            parse_elasticsearch_time_series(&parsed, self.max_series, self.max_time_series_rows)?
        };
        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }

    // -- REST API -----------------------------------------------------------

    async fn test_rest_api(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "REST API")?;
        let (status, body) = self
            .send_pinned(source, Method::GET, &base, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(status, &body, "REST API")?;
        Ok(())
    }

    async fn query_rest_api(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let base = required_http_url(source, "REST API")?;
        let desc: Value = serde_json::from_str(req.query)
            .map_err(|err| format!("REST API query must be a JSON request descriptor: {err}"))?;
        let obj = desc
            .as_object()
            .ok_or_else(|| "REST API query must be a JSON object.".to_string())?;

        let raw_path = obj
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_path.to_ascii_lowercase().starts_with("http://")
            || raw_path.to_ascii_lowercase().starts_with("https://")
        {
            return Err(
                "REST API query path must be relative to the configured data source URL."
                    .to_string(),
            );
        }
        let expanded_path = apply_elasticsearch_time_macros(raw_path, req.start_date, req.end_date);
        let url = if expanded_path.is_empty() {
            base.clone()
        } else if expanded_path.starts_with('/') {
            format!("{}{}", base.trim_end_matches('/'), expanded_path)
        } else {
            format!("{}/{}", base.trim_end_matches('/'), expanded_path)
        };

        let method = match obj
            .get("method")
            .and_then(Value::as_str)
            .map(|m| m.trim().to_ascii_uppercase())
            .as_deref()
        {
            None | Some("") | Some("GET") => Method::GET,
            Some("POST") => Method::POST,
            Some(other) => {
                return Err(format!(
                    "REST API connector supports only GET and POST methods (got {other})."
                ))
            }
        };

        let mut extra_headers: Vec<(&str, &str)> = Vec::new();
        let req_body = if method == Method::POST {
            obj.get("body").map(|b| {
                let raw = match b {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                extra_headers.push(("content-type", "application/json"));
                Bytes::from(apply_elasticsearch_time_macros(
                    &raw,
                    req.start_date,
                    req.end_date,
                ))
            })
        } else {
            None
        };

        let (status, body) = self
            .send_pinned(
                source,
                method,
                &url,
                &extra_headers,
                req_body,
                self.query_timeout,
            )
            .await?;
        ensure_http_ok(status, &body, "REST API")?;
        let parsed: Value = serde_json::from_slice(&body)
            .map_err(|_| "REST API endpoint returned non-JSON response.".to_string())?;

        let rows_path = obj
            .get("rowsPath")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let rows_val = match rows_path {
            Some(path) => traverse_json_path(&parsed, path)?,
            None => &parsed,
        };
        let rows = rows_val.as_array().ok_or_else(|| {
            "REST API response rowsPath did not resolve to a JSON array.".to_string()
        })?;

        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let shaped = if is_table {
            shape_json_rows_to_table(rows, self.max_table_rows)
        } else {
            let ts_field = obj
                .get("timestampField")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let val_field = obj
                .get("valueField")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let series_field = obj
                .get("seriesField")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let label_fields: Vec<String> = obj
                .get("labelFields")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            shape_json_rows_to_time_series(
                rows,
                ts_field,
                val_field,
                series_field,
                &label_fields,
                self.max_time_series_rows,
            )?
        };

        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }

    // -- External ClickHouse ------------------------------------------------

    fn clickhouse_http_url(&self, source: &DataSourceRecord) -> Result<String, String> {
        let trimmed = source.endpoint.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Ok(trimmed.trim_end_matches('/').to_string());
        }
        let (host, port) = database_host_port(source, 8123)?;
        let ssl = option_bool(source.additional_options.as_ref(), "sslEnabled").unwrap_or(false);
        let scheme = if ssl { "https" } else { "http" };
        Ok(format!("{scheme}://{host}:{port}"))
    }

    fn clickhouse_auth_headers(&self, source: &DataSourceRecord) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if let Some(ref user) = source.username {
            if !user.is_empty() {
                out.push(("X-ClickHouse-User", user.clone()));
            }
        }
        if let Some(ref pass) = source.password {
            if !pass.is_empty() {
                out.push(("X-ClickHouse-Key", pass.clone()));
            }
        }
        out
    }

    async fn test_clickhouse(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = self.clickhouse_http_url(source)?;
        let mut params = vec![("readonly", "1".to_string())];
        if let Some(ref db) = source.database_name {
            if !db.trim().is_empty() {
                params.push(("database", db.trim().to_string()));
            }
        }
        let url = build_url_with_query(&base, "/", &params);
        let ch_headers = self.clickhouse_auth_headers(source);
        let header_refs: Vec<(&str, &str)> =
            ch_headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (status, body) = self
            .send_pinned_with_auth(
                source,
                Method::POST,
                &url,
                &header_refs,
                Some(Bytes::from_static(b"SELECT 1")),
                self.connect_timeout,
                false,
            )
            .await?;
        ensure_http_ok(status, &body, "ClickHouse")?;
        Ok(())
    }

    async fn query_clickhouse(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        validate_read_only_sql(req.query)?;
        let sql = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        let sql_clean = sql.trim().trim_end_matches(';');
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let max_rows = if is_table {
            self.max_table_rows
        } else {
            self.max_time_series_rows
        };

        let base = self.clickhouse_http_url(source)?;
        let mut params = vec![
            ("readonly", "1".to_string()),
            (
                "max_execution_time",
                self.query_timeout.as_secs().to_string(),
            ),
            ("max_result_rows", (max_rows + 1).to_string()),
            ("result_overflow_mode", "break".to_string()),
        ];
        if let Some(ref db) = source.database_name {
            if !db.trim().is_empty() {
                params.push(("database", db.trim().to_string()));
            }
        }
        let url = build_url_with_query(&base, "/", &params);
        let ch_headers = self.clickhouse_auth_headers(source);
        let header_refs: Vec<(&str, &str)> =
            ch_headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let query_body = format!("{sql_clean} FORMAT JSONEachRow");
        let (status, body) = self
            .send_pinned_with_auth(
                source,
                Method::POST,
                &url,
                &header_refs,
                Some(Bytes::from(query_body)),
                self.query_timeout,
                false,
            )
            .await?;
        ensure_http_ok(status, &body, "ClickHouse")?;
        let text = String::from_utf8_lossy(&body);
        let mut rows = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let row: Value = serde_json::from_str(line)
                .map_err(|err| format!("ClickHouse returned invalid JSONEachRow line: {err}"))?;
            rows.push(row);
        }
        let shaped = if is_table {
            shape_json_rows_to_table(&rows, self.max_table_rows)
        } else {
            shape_json_rows_to_time_series(&rows, None, None, None, &[], self.max_time_series_rows)?
        };
        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }

    // -- External PostgreSQL ------------------------------------------------

    async fn build_postgres_pool(
        &self,
        source: &DataSourceRecord,
        timeout: Duration,
    ) -> Result<sqlx::PgPool, String> {
        let (host, port) = database_host_port(source, 5432)?;
        let ips = resolve_and_validate_host(&host, port, &self.ssrf_policy).await?;
        if ips.is_empty() {
            return Err("Could not resolve host for PostgreSQL.".to_string());
        }
        let ssl_mode = postgres_ssl_mode(source.additional_options.as_ref());

        // Dialed only at an address the egress guard approved (`hostaddr`), never by the host
        // name again: a name that resolves public for the check and internal a moment later
        // (DNS rebinding) is never reached. The name is still the one a checked certificate
        // must name, as Node's `pg`, connecting by name, checked it.
        let mut opts = PgConnectOptions::new()
            .host(&host)
            .port(port)
            .ssl_mode(ssl_mode)
            .options([
                ("default_transaction_read_only", "on"),
                ("statement_timeout", "30000"),
            ]);
        // A checked certificate may be signed by one of the public CAs or, as Node trusted
        // them, by a certificate of the file NODE_EXTRA_CA_CERTS names.
        if matches!(ssl_mode, PgSslMode::VerifyFull) {
            if let Some(pem) = ou_http_kit::process_extra_certificates_pem() {
                opts = opts.ssl_root_cert_from_pem(pem);
            }
        }
        if let Some(ref db) = source.database_name {
            if !db.trim().is_empty() {
                opts = opts.database(db.trim());
            }
        }
        if let Some(ref user) = source.username {
            if !user.is_empty() {
                opts = opts.username(user);
            }
        }
        if let Some(ref pass) = source.password {
            if !pass.is_empty() {
                opts = opts.password(pass);
            }
        }
        first_answering(&ips, |ip| {
            PgPoolOptions::new()
                .max_connections(1)
                .acquire_timeout(timeout)
                .connect_with(opts.clone().hostaddr(ip))
        })
        .await
        .map_err(|err| {
            format!(
                "Could not connect to PostgreSQL data source: {}",
                truncate_chars(&err.to_string(), ERROR_TEXT_MAX_CHARS)
            )
        })
    }

    async fn test_postgres(&self, source: &DataSourceRecord) -> Result<(), String> {
        let pool = self
            .build_postgres_pool(source, self.connect_timeout)
            .await?;
        let res =
            tokio::time::timeout(self.connect_timeout, sqlx::query("SELECT 1").execute(&pool))
                .await;
        pool.close().await;
        match res {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => Err(format!(
                "PostgreSQL health check failed: {}",
                truncate_chars(&err.to_string(), ERROR_TEXT_MAX_CHARS)
            )),
            Err(_) => Err("PostgreSQL health check timed out.".to_string()),
        }
    }

    async fn query_postgres(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        validate_read_only_sql(req.query)?;
        let sql = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        let sql_clean = sql.trim().trim_end_matches(';');
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let max_rows = if is_table {
            self.max_table_rows
        } else {
            self.max_time_series_rows
        };

        let pool = self
            .build_postgres_pool(source, self.connect_timeout)
            .await?;
        let wrapped = format!(
            "SELECT row_to_json(ou_q) AS row_json FROM ({sql_clean}) AS ou_q LIMIT {}",
            max_rows + 1
        );
        let res = tokio::time::timeout(
            self.query_timeout,
            sqlx::query(sqlx::AssertSqlSafe(wrapped.as_str())).fetch_all(&pool),
        )
        .await;
        pool.close().await;

        let pg_rows = match res {
            Ok(Ok(rows)) => rows,
            Ok(Err(err)) => {
                return Err(format!(
                    "PostgreSQL query failed: {}",
                    truncate_chars(&err.to_string(), ERROR_TEXT_MAX_CHARS)
                ))
            }
            Err(_) => return Err("PostgreSQL query timed out.".to_string()),
        };

        let mut rows = Vec::with_capacity(pg_rows.len());
        for row in pg_rows {
            let json_row: Value = row
                .try_get("row_json")
                .map_err(|err| format!("Failed to decode PostgreSQL row: {err}"))?;
            rows.push(json_row);
        }

        let shaped = if is_table {
            shape_json_rows_to_table(&rows, self.max_table_rows)
        } else {
            shape_json_rows_to_time_series(&rows, None, None, None, &[], self.max_time_series_rows)?
        };
        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }

    // -- MySQL (`sqlx::mysql`, read-only transaction + row limit) -----------

    async fn connect_mysql(&self, source: &DataSourceRecord) -> Result<MySqlConnection, String> {
        let host = source
            .database_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "MySQL data source is missing a database host. Set the host in the data source settings."
                    .to_string()
            })?;
        let port = source.database_port.unwrap_or(3306);
        let ips = resolve_and_validate_host(host, port, &self.ssrf_policy).await?;
        let validated_ip = ips
            .first()
            .copied()
            .ok_or_else(|| "Could not resolve host for MySQL.".to_string())?;

        let ssl_enabled = source
            .additional_options
            .as_ref()
            .and_then(|m| m.get("sslEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reject_unauthorized = source
            .additional_options
            .as_ref()
            .and_then(|m| m.get("sslRejectUnauthorized"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        // Always dial the approved address (DNS rebinding). With an IP as the
        // host, the certificate's chain is still verified (VerifyCa); its host
        // name cannot be, since sqlx offers no separate TLS server name.
        let ssl_mode = match (ssl_enabled, reject_unauthorized) {
            (false, _) => MySqlSslMode::Disabled,
            (true, true) => MySqlSslMode::VerifyCa,
            (true, false) => MySqlSslMode::Required,
        };
        let connect_host = validated_ip.to_string();

        let mut opts = MySqlConnectOptions::new()
            .host(&connect_host)
            .port(port)
            .ssl_mode(ssl_mode)
            .pipes_as_concat(false)
            .no_engine_substitution(false)
            .timezone(None)
            .set_names(false)
            .statement_cache_capacity(0);
        if let Some(ref db) = source.database_name {
            if !db.trim().is_empty() {
                opts = opts.database(db.trim());
            }
        }
        if let Some(ref user) = source.username {
            if !user.is_empty() {
                opts = opts.username(user);
            }
        }
        if let Some(ref pass) = source.password {
            opts = opts.password(pass);
        }

        tokio::time::timeout(self.connect_timeout, opts.connect())
            .await
            .map_err(|_| "Connection to MySQL timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "Could not connect to MySQL: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )
            })
    }

    async fn test_mysql(&self, source: &DataSourceRecord) -> Result<(), String> {
        let mut conn = self.connect_mysql(source).await?;
        let res =
            tokio::time::timeout(self.query_timeout, conn.execute(sqlx::raw_sql("SELECT 1"))).await;
        let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, conn.close()).await;
        match res {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => Err(format!(
                "MySQL connection test failed: {}",
                sanitize_sql_error(&err.to_string(), source)
            )),
            Err(_) => Err("MySQL connection test timed out.".to_string()),
        }
    }

    async fn query_mysql(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let with_macros = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        validate_read_only_sql(&with_macros)?;
        let final_sql = with_macros.trim().trim_end_matches(';');
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let max_rows = if is_table {
            self.max_table_rows
        } else {
            self.max_time_series_rows
        };
        let fetch_limit = max_rows + 1;

        let mut conn = self.connect_mysql(source).await?;
        let timeout_ms = self.query_timeout.as_millis();

        let query_res: Result<(Vec<Value>, bool), String> = async {
            // Best-effort server-side timeout (unknown on MariaDB / older MySQL).
            let max_exec_sql = format!("SET SESSION MAX_EXECUTION_TIME = {timeout_ms}");
            let _ = tokio::time::timeout(
                self.connect_timeout,
                conn.execute(sqlx::raw_sql(sqlx::AssertSqlSafe(max_exec_sql.as_str()))),
            )
            .await;

            // Server-side row cap at max_rows + 1 so truncation stays detectable.
            let select_limit_sql = format!("SET SESSION SQL_SELECT_LIMIT = {fetch_limit}");
            tokio::time::timeout(
                self.connect_timeout,
                conn.execute(sqlx::raw_sql(sqlx::AssertSqlSafe(
                    select_limit_sql.as_str(),
                ))),
            )
            .await
            .map_err(|_| "MySQL query setup timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "MySQL query setup failed: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )
            })?;

            // Server-enforced read-only transaction.
            tokio::time::timeout(
                self.connect_timeout,
                conn.execute(sqlx::raw_sql("START TRANSACTION READ ONLY")),
            )
            .await
            .map_err(|_| "MySQL transaction setup timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "MySQL read-only transaction failed: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )
            })?;

            let read_fut = async {
                let mut stream = conn.fetch(sqlx::raw_sql(sqlx::AssertSqlSafe(final_sql)));
                let mut rows = Vec::new();
                while let Some(row) = stream.try_next().await? {
                    rows.push(mysql_row_to_json(&row));
                    if rows.len() >= fetch_limit {
                        return Ok::<_, sqlx::Error>((rows, true));
                    }
                }
                Ok((rows, false))
            };
            match tokio::time::timeout(self.query_timeout, read_fut).await {
                Ok(Ok(pair)) => Ok(pair),
                Ok(Err(err)) => Err(format!(
                    "MySQL query failed: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )),
                Err(_) => Err("MySQL query timed out.".to_string()),
            }
        }
        .await;

        // Best-effort rollback and close unless stream was truncated early.
        let truncated_early = matches!(&query_res, Ok((_, true)));
        if !truncated_early {
            let _ = tokio::time::timeout(
                SQL_TEARDOWN_TIMEOUT,
                conn.execute(sqlx::raw_sql("ROLLBACK")),
            )
            .await;
            let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, conn.close()).await;
        }

        let (rows, _) = query_res?;
        let shaped = if is_table {
            shape_json_rows_to_table(&rows, self.max_table_rows)
        } else {
            shape_json_rows_to_time_series(&rows, None, None, None, &[], self.max_time_series_rows)?
        };
        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }

    // -- Microsoft SQL Server (`tiberius` TDS 7.3, rolled-back txn) ---------

    async fn connect_sql_server(
        &self,
        source: &DataSourceRecord,
    ) -> Result<Client<Compat<TcpStream>>, String> {
        let host = source
            .database_host
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "Microsoft SQL Server data source is missing a database host. Set the host in the data source settings."
                    .to_string()
            })?;
        let port = source.database_port.unwrap_or(1433);
        let ips = resolve_and_validate_host(host, port, &self.ssrf_policy).await?;
        let validated_ip = ips
            .first()
            .copied()
            .ok_or_else(|| "Could not resolve host for Microsoft SQL Server.".to_string())?;

        let ssl_enabled = source
            .additional_options
            .as_ref()
            .and_then(|m| m.get("sslEnabled"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reject_unauthorized = source
            .additional_options
            .as_ref()
            .and_then(|m| m.get("sslRejectUnauthorized"))
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let mut tds = TdsConfig::new();
        tds.host(host);
        tds.port(port);
        if let Some(ref db) = source.database_name {
            if !db.trim().is_empty() {
                tds.database(db.trim());
            }
        }
        tds.application_name("OneUptime-DataSource");
        tds.authentication(AuthMethod::sql_server(
            source.username.as_deref().unwrap_or(""),
            source.password.as_deref().unwrap_or(""),
        ));
        if ssl_enabled {
            tds.encryption(EncryptionLevel::Required);
            if !reject_unauthorized {
                tds.trust_cert();
            }
        } else {
            tds.encryption(EncryptionLevel::NotSupported);
            tds.trust_cert();
        }

        let addr = SocketAddr::new(validated_ip, port);
        let open_fut = async {
            let tcp = TcpStream::connect(addr)
                .await
                .map_err(|err| format!("Could not reach Microsoft SQL Server: {err}"))?;
            let _ = tcp.set_nodelay(true);
            Client::connect(tds, tcp.compat_write())
                .await
                .map_err(|err| format!("Could not connect to Microsoft SQL Server: {err}"))
        };

        tokio::time::timeout(self.connect_timeout, open_fut)
            .await
            .map_err(|_| "Connection to Microsoft SQL Server timed out.".to_string())?
            .map_err(|msg| sanitize_sql_error(&msg, source))
    }

    async fn execute_sql_server_readonly(
        &self,
        source: &DataSourceRecord,
        sql: &str,
        row_fetch_limit: usize,
    ) -> Result<Vec<Value>, String> {
        let mut client = self.connect_sql_server(source).await?;
        let mut txn_begun = false;

        let res: Result<Vec<Value>, String> = async {
            tokio::time::timeout(self.connect_timeout, async {
                let _ = client
                    .simple_query("BEGIN TRANSACTION")
                    .await?
                    .into_results()
                    .await?;
                Ok::<(), tiberius::error::Error>(())
            })
            .await
            .map_err(|_| "Microsoft SQL Server transaction setup timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "Microsoft SQL Server transaction failed: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )
            })?;
            txn_begun = true;

            let rowcount_sql = format!("SET ROWCOUNT {row_fetch_limit}");
            tokio::time::timeout(self.connect_timeout, async {
                let _ = client
                    .simple_query(rowcount_sql)
                    .await?
                    .into_results()
                    .await?;
                Ok::<(), tiberius::error::Error>(())
            })
            .await
            .map_err(|_| "Microsoft SQL Server row limit setup timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "Microsoft SQL Server query setup failed: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )
            })?;

            let rows = tokio::time::timeout(self.query_timeout, async {
                client.simple_query(sql).await?.into_first_result().await
            })
            .await
            .map_err(|_| "Microsoft SQL Server query timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "Microsoft SQL Server query failed: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )
            })?;

            Ok(rows.iter().map(mssql_row_to_json).collect())
        }
        .await;

        if txn_begun {
            let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, async {
                if let Ok(stream) = client
                    .simple_query("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION")
                    .await
                {
                    let _ = stream.into_results().await;
                }
            })
            .await;
        }
        let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, client.close()).await;

        res
    }

    async fn test_sql_server(&self, source: &DataSourceRecord) -> Result<(), String> {
        let _ = self
            .execute_sql_server_readonly(source, "SELECT 1", 1)
            .await?;
        Ok(())
    }

    async fn query_sql_server(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let final_sql = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        validate_read_only_sql(&final_sql)?;
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let max_rows = if is_table {
            self.max_table_rows
        } else {
            self.max_time_series_rows
        };

        let rows = self
            .execute_sql_server_readonly(source, final_sql.trim(), max_rows + 1)
            .await?;

        let shaped = if is_table {
            shape_json_rows_to_table(&rows, self.max_table_rows)
        } else {
            shape_json_rows_to_time_series(&rows, None, None, None, &[], self.max_time_series_rows)?
        };
        Ok(DataSourceQueryResult {
            result_kind: if is_table {
                "Table".to_string()
            } else {
                "TimeSeries".to_string()
            },
            result: shaped,
            narrowed_service_ids: req.service_ids.map(|s| s.to_vec()),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }
}

/// Redacts sensitive connection credentials from SQL driver errors before
/// returning them to callers (`SqlResultShaper.sanitizeError`).
pub fn sanitize_sql_error(raw: &str, source: &DataSourceRecord) -> String {
    let mut cleaned = raw.to_string();
    for secret in [
        source.password.as_deref(),
        source.api_token.as_deref(),
        source.database_host.as_deref(),
        source.username.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if !secret.is_empty() {
            cleaned = cleaned.replace(secret, "[REDACTED]");
        }
    }
    truncate_chars(&cleaned, ERROR_TEXT_MAX_CHARS)
}

fn mysql_row_to_json(row: &MySqlRow) -> Value {
    let mut obj = Map::new();
    for (idx, col) in row.columns().iter().enumerate() {
        let bytes = row
            .try_get_unchecked::<Option<Vec<u8>>, _>(idx)
            .ok()
            .flatten();
        let val = mysql_cell_to_json(col.type_info().name(), bytes.as_deref());
        obj.insert(col.name().to_string(), val);
    }
    Value::Object(obj)
}

fn mysql_cell_to_json(type_name: &str, bytes: Option<&[u8]>) -> Value {
    let Some(raw) = bytes else {
        return Value::Null;
    };
    let text = String::from_utf8_lossy(raw);
    match type_name.split(' ').next().unwrap_or_default() {
        "BOOLEAN" | "TINYINT" | "SMALLINT" | "MEDIUMINT" | "INT" | "BIGINT" | "YEAR" | "FLOAT"
        | "DOUBLE" => text
            .trim()
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::Null, Value::Number),
        "DATE" => NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or_else(
                || Value::String(text.into_owned()),
                |dt| Value::String(dt.and_utc().to_rfc3339()),
            ),
        "DATETIME" | "TIMESTAMP" => {
            NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M:%S%.f").map_or_else(
                |_| Value::String(text.into_owned()),
                |dt| Value::String(dt.and_utc().to_rfc3339()),
            )
        }
        "JSON" => serde_json::from_slice::<Value>(raw).unwrap_or(Value::Null),
        "BIT" | "BINARY" | "VARBINARY" | "TINYBLOB" | "BLOB" | "MEDIUMBLOB" | "LONGBLOB"
        | "GEOMETRY" => Value::String("[binary]".to_string()),
        _ => Value::String(text.into_owned()),
    }
}

fn mssql_row_to_json(row: &TdsRow) -> Value {
    let mut obj = Map::new();
    for (col, data) in row.cells() {
        obj.insert(col.name().to_string(), mssql_cell_to_json(data));
    }
    Value::Object(obj)
}

/// Converts a single `tiberius::ColumnData` cell into JSON for SQL result shaping.
pub fn mssql_cell_to_json(data: &ColumnData<'static>) -> Value {
    let iso_dt = |dt: Option<NaiveDateTime>| {
        dt.map_or(Value::Null, |d| Value::String(d.and_utc().to_rfc3339()))
    };
    let finite_f64 = |n: f64| serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number);
    match data {
        ColumnData::U8(v) => v.map_or(Value::Null, Value::from),
        ColumnData::I16(v) => v.map_or(Value::Null, Value::from),
        ColumnData::I32(v) => v.map_or(Value::Null, Value::from),
        ColumnData::I64(v) => v.map_or(Value::Null, Value::from),
        ColumnData::F32(v) => v.map_or(Value::Null, |n| finite_f64(f64::from(n))),
        ColumnData::F64(v) => v.map_or(Value::Null, finite_f64),
        ColumnData::Bit(v) => v.map_or(Value::Null, Value::Bool),
        ColumnData::String(v) => v
            .as_ref()
            .map_or(Value::Null, |s| Value::String(s.to_string())),
        ColumnData::Guid(v) => {
            v.map_or(Value::Null, |g| Value::String(g.to_string().to_uppercase()))
        }
        ColumnData::Binary(v) => v
            .as_ref()
            .map_or(Value::Null, |_| Value::String("[binary]".to_string())),
        ColumnData::Numeric(v) => v.map_or(Value::Null, |n| finite_f64(n.into())),
        ColumnData::Xml(v) => v
            .as_ref()
            .map_or(Value::Null, |xml| Value::String(xml.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            iso_dt(NaiveDateTime::from_sql(data).ok().flatten())
        }
        ColumnData::Date(_) => iso_dt(
            NaiveDate::from_sql(data)
                .ok()
                .flatten()
                .and_then(|d| d.and_hms_opt(0, 0, 0)),
        ),
        ColumnData::Time(_) => iso_dt(
            NaiveTime::from_sql(data)
                .ok()
                .flatten()
                .map(|t| NaiveDateTime::new(NaiveDate::default(), t)),
        ),
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map_or(Value::Null, |dt| {
                Value::String(dt.with_timezone(&Utc).to_rfc3339())
            }),
    }
}

// ============================================================================
// SqlQueryGuard (Port of Node's SqlQueryGuard.ts)
// ============================================================================

/// Validates that `sql` is a single read-only SQL statement (exact parity with
/// Node's `SqlQueryGuard.assertReadOnly`).
pub fn validate_read_only_sql(sql: &str) -> Result<(), String> {
    if sql.trim().is_empty() {
        return Err("SQL query is required.".to_string());
    }
    let stripped = strip_sql_literals_and_comments(sql)?;
    let without_trailing_semi = stripped.trim_end();
    let without_trailing_semi = without_trailing_semi
        .strip_suffix(';')
        .unwrap_or(without_trailing_semi);
    if without_trailing_semi.contains(';') {
        return Err("Only a single SQL statement is allowed per query.".to_string());
    }

    let words = extract_sql_words(without_trailing_semi);
    let first = words
        .first()
        .map(|w| w.to_ascii_uppercase())
        .unwrap_or_default();
    if !ALLOWED_SQL_HEAD_KEYWORDS.contains(&first.as_str()) {
        return Err(format!(
            "Only read-only queries are allowed (must start with {}).",
            ALLOWED_SQL_HEAD_KEYWORDS.join(", ")
        ));
    }

    for word in &words {
        let upper = word.to_ascii_uppercase();
        if FORBIDDEN_SQL_KEYWORDS.contains(&upper.as_str()) {
            return Err(format!(
                "Query contains a keyword that is not allowed in read-only data source queries: {upper}. Quote it if it is a column or table name."
            ));
        }
        let lower = word.to_ascii_lowercase();
        if lower.starts_with("xp_") || lower.starts_with("sp_") {
            return Err(
                "Query contains system stored procedures (sp_*/xp_*), which is not allowed in read-only data source queries."
                    .to_string(),
            );
        }
    }

    Ok(())
}

fn strip_sql_literals_and_comments(sql: &str) -> Result<String, String> {
    let bytes = sql.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        // Line comment: `-- ... \n`
        if bytes[i] == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            out.push(' ');
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment: `/* ... */` (reject MySQL conditional `/*!` and nested `/*`)
        if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            if i + 2 < len && bytes[i + 2] == b'!' {
                return Err(
                    "MySQL conditional comments (/*! ... */) are not allowed in data source queries."
                        .to_string(),
                );
            }
            out.push(' ');
            i += 2;
            let mut closed = false;
            while i + 1 < len {
                if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    return Err(
                        "Nested block comments are not allowed in data source queries.".to_string(),
                    );
                }
                if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unterminated block comment in SQL query.".to_string());
            }
            continue;
        }
        // Backslash-escaped quote anywhere outside comments is rejected outright.
        if bytes[i] == b'\\' && i + 1 < len && (bytes[i + 1] == b'\'' || bytes[i + 1] == b'"') {
            return Err(
                "Backslash-escaped quotes are not allowed; use doubled quotes ('') instead."
                    .to_string(),
            );
        }
        // Single-quoted string literal (`'...'` with `''` escaping)
        if bytes[i] == b'\'' {
            out.push(' ');
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b'\\'
                    && i + 1 < len
                    && (bytes[i + 1] == b'\'' || bytes[i + 1] == b'"')
                {
                    return Err(
                        "Backslash-escaped quotes are not allowed; use doubled quotes ('') instead."
                            .to_string(),
                    );
                }
                if bytes[i] == b'\'' {
                    if i + 1 < len && bytes[i + 1] == b'\'' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unterminated string literal in SQL query.".to_string());
            }
            continue;
        }
        // Double-quoted or backtick-quoted identifier
        if bytes[i] == b'"' || bytes[i] == b'`' {
            let quote = bytes[i];
            out.push(' ');
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b'\\'
                    && i + 1 < len
                    && (bytes[i + 1] == b'\'' || bytes[i + 1] == b'"')
                {
                    return Err(
                        "Backslash-escaped quotes are not allowed; use doubled quotes instead."
                            .to_string(),
                    );
                }
                if bytes[i] == quote {
                    if i + 1 < len && bytes[i + 1] == quote {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unterminated quoted identifier in SQL query.".to_string());
            }
            continue;
        }
        // T-SQL bracket-quoted identifier `[...]`
        if bytes[i] == b'[' {
            out.push(' ');
            i += 1;
            let mut closed = false;
            while i < len {
                if bytes[i] == b']' {
                    if i + 1 < len && bytes[i + 1] == b']' {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("Unterminated bracket identifier in SQL query.".to_string());
            }
            continue;
        }
        // Dollar-quoted PostgreSQL strings (`$$...$$` or `$tag$...$tag$`) are rejected to prevent smuggling
        if bytes[i] == b'$' {
            let rest = &sql[i..];
            if !rest.starts_with("$__") {
                if let Some(end_tag) = rest[1..].find('$') {
                    let tag_inner = &rest[1..1 + end_tag];
                    if tag_inner.is_empty()
                        || tag_inner
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        return Err(
                            "Dollar-quoted SQL strings are not allowed in data source queries."
                                .to_string(),
                        );
                    }
                }
            }
        }

        // Regular character (UTF-8 safe step)
        if let Some(ch) = sql[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    Ok(out)
}

fn extract_sql_words(stripped: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in stripped.char_indices() {
        let is_word = ch.is_ascii_alphanumeric() || ch == '_';
        match (start, is_word) {
            (None, true) => start = Some(idx),
            (Some(s), false) => {
                words.push(&stripped[s..idx]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push(&stripped[s..]);
    }
    words
}

/// Replaces `$__startTimeMs`, `$__endTimeMs`, `$__startTime`, `$__endTime`,
/// and `$__rangeSeconds` in SQL queries (longer tokens first).
pub fn apply_sql_time_macros(
    sql: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
) -> String {
    let range_secs = (end_date - start_date).num_seconds().max(0);
    let start_fmt = format!("'{}'", start_date.format("%Y-%m-%d %H:%M:%S"));
    let end_fmt = format!("'{}'", end_date.format("%Y-%m-%d %H:%M:%S"));
    replace_macro_tokens(
        sql,
        &[
            ("$__startTimeMs", start_date.timestamp_millis().to_string()),
            ("$__endTimeMs", end_date.timestamp_millis().to_string()),
            ("$__startTime", start_fmt),
            ("$__endTime", end_fmt),
            ("$__rangeSeconds", range_secs.to_string()),
        ],
    )
}

fn apply_elasticsearch_time_macros(
    raw: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
) -> String {
    let range_secs = (end_date - start_date).num_seconds().max(0);
    replace_macro_tokens(
        raw,
        &[
            ("$__startTimeMs", start_date.timestamp_millis().to_string()),
            ("$__endTimeMs", end_date.timestamp_millis().to_string()),
            ("$__startTime", start_date.to_rfc3339()),
            ("$__endTime", end_date.to_rfc3339()),
            ("$__rangeSeconds", range_secs.to_string()),
        ],
    )
}

/// Replaces Grafana PromQL interval macros (`$__rate_interval`, `$__interval`,
/// `$__range`, `$__range_s`, `$__range_ms`).
pub fn apply_grafana_interval_macros(
    query: &str,
    start_date: DateTime<Utc>,
    end_date: DateTime<Utc>,
    step_in_seconds: u64,
) -> String {
    let step = step_in_seconds.max(1);
    let rate_interval = step.saturating_mul(4).max(60);
    let range_secs = (end_date - start_date).num_seconds().max(1);
    let range_ms = (end_date - start_date).num_milliseconds().max(1);
    replace_macro_tokens(
        query,
        &[
            ("$__rate_interval", format!("{rate_interval}s")),
            ("$__interval_ms", (step * 1000).to_string()),
            ("$__interval", format!("{step}s")),
            ("$__range_ms", range_ms.to_string()),
            ("$__range_s", range_secs.to_string()),
            ("$__range", format!("{range_secs}s")),
        ],
    )
}

fn replace_macro_tokens(input: &str, replacements: &[(&str, String)]) -> String {
    let mut current = input.to_string();
    for (token, value) in replacements {
        let mut next = String::with_capacity(current.len());
        let mut cursor = 0;
        while let Some(pos) = current[cursor..].find(token) {
            let abs = cursor + pos;
            let after = abs + token.len();
            let boundary_ok = current[after..]
                .chars()
                .next()
                .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
            next.push_str(&current[cursor..abs]);
            if boundary_ok {
                next.push_str(value);
            } else {
                next.push_str(token);
            }
            cursor = after;
        }
        next.push_str(&current[cursor..]);
        current = next;
    }
    current
}

// ============================================================================
// Egress Guard, URL / Auth / Shaping Helpers
// ============================================================================

pub(crate) async fn resolve_and_validate_url(
    raw_url: &str,
    policy: &SsrfPolicy,
) -> Result<(Url, Vec<IpAddr>), String> {
    let parsed = Url::parse(raw_url).map_err(|err| format!("Invalid data source URL: {err}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "Data source URL is missing a host.".to_string())?;
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "Unsupported URL scheme for data source.".to_string())?;

    policy
        .validate_hostname(bare_host)
        .map_err(|err| format!("Data source target blocked by egress guard: {err}"))?;

    let ips: Vec<IpAddr> = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        let addrs = tokio::net::lookup_host((bare_host, port))
            .await
            .map_err(|err| format!("Could not resolve data source host '{bare_host}': {err}"))?;
        let mut resolved: Vec<IpAddr> = Vec::new();
        for addr in addrs {
            if !resolved.contains(&addr.ip()) {
                resolved.push(addr.ip());
            }
        }
        if resolved.is_empty() {
            return Err(format!(
                "Could not resolve any IP addresses for host '{bare_host}'."
            ));
        }
        resolved
    };

    let validated = policy
        .validate_url_and_ips(raw_url, &ips)
        .map_err(|err| format!("Data source target blocked by egress guard: {err}"))?;
    Ok((validated, ips))
}

async fn resolve_and_validate_host(
    host: &str,
    port: u16,
    policy: &SsrfPolicy,
) -> Result<Vec<IpAddr>, String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err("Database host is required.".to_string());
    }
    let synthetic = if trimmed.contains(':') && !trimmed.starts_with('[') {
        format!("http://[{trimmed}]:{port}/")
    } else {
        format!("http://{trimmed}:{port}/")
    };
    let (_, ips) = resolve_and_validate_url(&synthetic, policy).await?;
    Ok(ips)
}

fn required_http_url(source: &DataSourceRecord, label: &str) -> Result<String, String> {
    let trimmed = source.endpoint.trim();
    if trimmed.is_empty() {
        return Err(format!("{label} data sources require a URL."));
    }
    Ok(trimmed.to_string())
}

/// What `connect` makes of the first of `addresses` that answers, each tried in turn, as Node's
/// `pg`, dialing a name, tried each family: an address nothing answers at (refused,
/// unreachable, or silent until the timeout) gives way to the next, and any other failure - a
/// password or a certificate refused - is the answer. `addresses` holds one at least.
async fn first_answering<T, F, Fut>(addresses: &[IpAddr], mut connect: F) -> Result<T, sqlx::Error>
where
    F: FnMut(IpAddr) -> Fut,
    Fut: std::future::Future<Output = Result<T, sqlx::Error>>,
{
    let mut unanswered = None;
    for &address in addresses {
        match connect(address).await {
            Ok(connected) => return Ok(connected),
            Err(error @ (sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut)) => {
                unanswered = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(unanswered.unwrap_or(sqlx::Error::PoolTimedOut))
}

fn database_host_port(
    source: &DataSourceRecord,
    default_port: u16,
) -> Result<(String, u16), String> {
    if let Some(ref host) = source.database_host {
        let trimmed = host.trim();
        if !trimmed.is_empty() {
            return Ok((
                trimmed.to_string(),
                source.database_port.unwrap_or(default_port),
            ));
        }
    }
    let ep = source.endpoint.trim();
    if ep.is_empty() {
        return Err("Database host is required.".to_string());
    }
    if let Ok(parsed) = Url::parse(ep) {
        if let Some(host) = parsed.host_str() {
            let bare = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(host);
            return Ok((
                bare.to_string(),
                parsed
                    .port()
                    .or(source.database_port)
                    .unwrap_or(default_port),
            ));
        }
    }
    if let Some((h, p)) = ep.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return Ok((h.trim_matches(['[', ']']).to_string(), port));
        }
    }
    Ok((ep.to_string(), source.database_port.unwrap_or(default_port)))
}

fn build_auth_headers(source: &DataSourceRecord) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    if let Some(ref token) = source.api_token {
        if !token.trim().is_empty() {
            let val = HeaderValue::from_str(&format!("Bearer {}", token.trim()))
                .map_err(|_| "Invalid API token header value.".to_string())?;
            headers.insert(header::AUTHORIZATION, val);
        }
    } else if source.username.as_deref().is_some_and(|u| !u.is_empty())
        || source.password.as_deref().is_some_and(|p| !p.is_empty())
    {
        let user = source.username.as_deref().unwrap_or("");
        let pass = source.password.as_deref().unwrap_or("");
        let encoded = BASE64_STANDARD.encode(format!("{user}:{pass}"));
        let val = HeaderValue::from_str(&format!("Basic {encoded}"))
            .map_err(|_| "Invalid Basic auth header value.".to_string())?;
        headers.insert(header::AUTHORIZATION, val);
    }

    merge_custom_headers(source, &mut headers)?;
    Ok(headers)
}

fn build_custom_headers_only(source: &DataSourceRecord) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    merge_custom_headers(source, &mut headers)?;
    Ok(headers)
}

fn merge_custom_headers(source: &DataSourceRecord, headers: &mut HeaderMap) -> Result<(), String> {
    for (raw_name, raw_val) in &source.custom_headers {
        if raw_name.contains(['\r', '\n']) || raw_val.contains(['\r', '\n']) {
            return Err("Custom headers must not contain newline characters.".to_string());
        }
        let name = HeaderName::from_bytes(raw_name.trim().as_bytes())
            .map_err(|err| format!("Invalid custom header name '{raw_name}': {err}"))?;
        let val = HeaderValue::from_str(raw_val)
            .map_err(|err| format!("Invalid custom header value for '{raw_name}': {err}"))?;
        headers.insert(name, val);
    }

    Ok(())
}

fn ensure_http_ok(status: u16, body: &[u8], label: &str) -> Result<(), String> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let snippet = String::from_utf8_lossy(body);
    Err(format!(
        "{label} returned HTTP {status}: {}",
        truncate_chars(snippet.trim(), ERROR_TEXT_MAX_CHARS)
    ))
}

fn build_url_with_query(base: &str, path: &str, params: &[(&str, String)]) -> String {
    let trimmed = base.trim_end_matches('/');
    let norm_path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    if params.is_empty() {
        format!("{trimmed}{norm_path}")
    } else {
        format!("{trimmed}{norm_path}?{}", encode_form_pairs(params))
    }
}

fn encode_form_pairs(params: &[(&str, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

fn default_step_in_seconds(start: DateTime<Utc>, end: DateTime<Utc>) -> u64 {
    let span_secs = (end - start).num_seconds().max(1);
    let step = (span_secs / TARGET_STEP_POINTS).max(1);
    u64::try_from(step).unwrap_or(60)
}

fn format_unix_seconds(dt: DateTime<Utc>) -> String {
    let secs = dt.timestamp();
    let sub_ms = dt.timestamp_subsec_millis();
    if sub_ms == 0 {
        secs.to_string()
    } else {
        format!("{secs}.{sub_ms:03}")
    }
}

fn to_unix_nanoseconds(dt: DateTime<Utc>) -> String {
    let ns = i128::from(dt.timestamp_millis()) * 1_000_000;
    ns.to_string()
}

fn option_bool(opts: Option<&Value>, key: &str) -> Option<bool> {
    opts.and_then(|v| v.get(key)).and_then(Value::as_bool)
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

// ============================================================================
// Response Shapers (Prometheus, Loki, Elasticsearch, SQL / REST JSON Rows)
// ============================================================================

fn assert_prometheus_success(body: &Value) -> Result<&Map<String, Value>, String> {
    let envelope = body.as_object().ok_or_else(|| {
        "Prometheus returned an unexpected response shape (expected a JSON object with a status field)."
            .to_string()
    })?;
    let status = envelope
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if status == "error" {
        let err_text = envelope
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown error");
        return Err(format!(
            "Prometheus query failed: {}",
            truncate_chars(err_text, ERROR_TEXT_MAX_CHARS)
        ));
    }
    if status != "success" {
        return Err(format!(
            "Prometheus returned an unexpected status: {}",
            truncate_chars(status, 100)
        ));
    }
    envelope
        .get("data")
        .and_then(Value::as_object)
        .ok_or_else(|| "Prometheus response is missing the data field.".to_string())
}

fn metric_matches_series_labels(
    metric: Option<&Map<String, Value>>,
    series_labels: Option<&Map<String, Value>>,
) -> bool {
    let Some(expected) = series_labels else {
        return true;
    };
    if expected.is_empty() {
        return true;
    }
    let Some(actual) = metric else {
        return false;
    };
    expected.iter().all(|(k, v)| {
        let expected_str = v.as_str().unwrap_or("");
        actual.get(k).and_then(Value::as_str) == Some(expected_str)
    })
}

fn parse_prom_sample(pair: &Value) -> Option<(DateTime<Utc>, f64)> {
    let arr = pair.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let ts_secs = arr[0]
        .as_f64()
        .or_else(|| arr[0].as_str().and_then(|s| s.parse::<f64>().ok()))?;
    let val = arr[1]
        .as_f64()
        .or_else(|| arr[1].as_str().and_then(|s| s.parse::<f64>().ok()))?;
    if !ts_secs.is_finite() || !val.is_finite() {
        return None;
    }
    let ts_ms = (ts_secs * 1000.0).round() as i64;
    let dt = Utc.timestamp_millis_opt(ts_ms).single()?;
    Some((dt, val))
}

/// Converts a Prometheus `metric` label map into `AggregatedModel.attributes`,
/// matching Node's `PrometheusConnector.metricToAttributes`:
/// strips `__name__`; when stripping `__name__` leaves no other labels but
/// `__name__` was non-empty, keeps `{ "__name__": metricName }` so the series
/// still has a readable title; otherwise returns `None`.
fn prometheus_metric_to_attributes(
    metric: Option<&Map<String, Value>>,
) -> Option<Map<String, Value>> {
    let labels = metric?;
    let mut attrs = Map::new();
    for (k, v) in labels {
        if k == "__name__" {
            continue;
        }
        let s = match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        attrs.insert(k.clone(), Value::String(s));
    }
    if !attrs.is_empty() {
        return Some(attrs);
    }
    if let Some(name) = labels
        .get("__name__")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        attrs.insert("__name__".to_string(), Value::String(name.to_string()));
        return Some(attrs);
    }
    None
}

fn parse_prometheus_range_series(
    data: &Map<String, Value>,
    series_labels: Option<&Map<String, Value>>,
    max_series: usize,
    max_points: usize,
) -> Result<Value, String> {
    let result_type = data
        .get("resultType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = data
        .get("result")
        .ok_or_else(|| "Prometheus data missing result field.".to_string())?;

    let mut points: Vec<Value> = Vec::new();
    let mut truncated = false;
    match result_type {
        "matrix" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus matrix result must be an array.".to_string())?;
            let mut series_count = 0usize;
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                if series_count >= max_series {
                    truncated = true;
                    break;
                }
                series_count += 1;
                let attrs = prometheus_metric_to_attributes(metric);
                let Some(values) = obj.get("values").and_then(Value::as_array) else {
                    continue;
                };
                for pair in values {
                    if points.len() >= max_points {
                        truncated = true;
                        break;
                    }
                    let Some((dt, val)) = parse_prom_sample(pair) else {
                        continue;
                    };
                    let mut row = Map::new();
                    row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                    row.insert("value".to_string(), json!(val));
                    if let Some(ref a) = attrs {
                        row.insert("attributes".to_string(), Value::Object(a.clone()));
                    }
                    points.push(Value::Object(row));
                }
                if points.len() >= max_points {
                    break;
                }
            }
        }
        "vector" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus vector result must be an array.".to_string())?;
            let mut series_count = 0usize;
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                if series_count >= max_series || points.len() >= max_points {
                    truncated = true;
                    break;
                }
                series_count += 1;
                let Some(pair) = obj.get("value") else {
                    continue;
                };
                let Some((dt, val)) = parse_prom_sample(pair) else {
                    continue;
                };
                let mut row = Map::new();
                row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                row.insert("value".to_string(), json!(val));
                if let Some(attrs) = prometheus_metric_to_attributes(metric) {
                    row.insert("attributes".to_string(), Value::Object(attrs));
                }
                points.push(Value::Object(row));
            }
        }
        "scalar" => {
            if let Some((dt, val)) = parse_prom_sample(result) {
                points.push(json!({
                    "timestamp": dt.to_rfc3339(),
                    "value": val,
                }));
            }
        }
        other => {
            return Err(format!(
                "Unsupported Prometheus resultType for TimeSeries: {other}"
            ))
        }
    }

    Ok(json!({
        "data": points,
        "truncated": truncated,
    }))
}

fn parse_prometheus_instant_table(
    data: &Map<String, Value>,
    series_labels: Option<&Map<String, Value>>,
    max_rows: usize,
) -> Result<Value, String> {
    let result_type = data
        .get("resultType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = data
        .get("result")
        .ok_or_else(|| "Prometheus data missing result field.".to_string())?;

    let mut rows: Vec<Value> = Vec::new();
    match result_type {
        "vector" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus vector result must be an array.".to_string())?;
            for item in items {
                if rows.len() >= max_rows {
                    break;
                }
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                let Some((dt, val)) = obj.get("value").and_then(parse_prom_sample) else {
                    continue;
                };
                let mut row = Map::new();
                if let Some(labels) = metric {
                    for (k, v) in labels {
                        row.insert(k.clone(), v.clone());
                    }
                }
                row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                row.insert("value".to_string(), json!(val));
                rows.push(Value::Object(row));
            }
        }
        "matrix" => {
            let items = result
                .as_array()
                .ok_or_else(|| "Prometheus matrix result must be an array.".to_string())?;
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let metric = obj.get("metric").and_then(Value::as_object);
                if !metric_matches_series_labels(metric, series_labels) {
                    continue;
                }
                let Some(values) = obj.get("values").and_then(Value::as_array) else {
                    continue;
                };
                for pair in values {
                    if rows.len() >= max_rows {
                        break;
                    }
                    let Some((dt, val)) = parse_prom_sample(pair) else {
                        continue;
                    };
                    let mut row = Map::new();
                    if let Some(labels) = metric {
                        for (k, v) in labels {
                            row.insert(k.clone(), v.clone());
                        }
                    }
                    row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                    row.insert("value".to_string(), json!(val));
                    rows.push(Value::Object(row));
                }
                if rows.len() >= max_rows {
                    break;
                }
            }
        }
        "scalar" => {
            if let Some((dt, val)) = parse_prom_sample(result) {
                rows.push(json!({
                    "timestamp": dt.to_rfc3339(),
                    "value": val,
                }));
            }
        }
        other => {
            return Err(format!(
                "Unsupported Prometheus resultType for Table: {other}"
            ))
        }
    }

    Ok(shape_json_rows_to_table(&rows, max_rows))
}

fn parse_loki_streams_table(data: &Map<String, Value>, max_rows: usize) -> Result<Value, String> {
    let items = data
        .get("result")
        .and_then(Value::as_array)
        .ok_or_else(|| "Loki streams result must be an array.".to_string())?;
    let mut rows = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let stream = obj.get("stream").and_then(Value::as_object);
        let Some(values) = obj.get("values").and_then(Value::as_array) else {
            continue;
        };
        for pair in values {
            if rows.len() >= max_rows {
                break;
            }
            let Some(arr) = pair.as_array() else {
                continue;
            };
            if arr.len() < 2 {
                continue;
            }
            let ts_ns = arr[0]
                .as_str()
                .and_then(|s| s.trim().parse::<i128>().ok())
                .or_else(|| arr[0].as_i64().map(i128::from));
            let ts_str = ts_ns
                .and_then(|ns| i64::try_from(ns / 1_000_000).ok())
                .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
                .map(|dt| dt.to_rfc3339())
                .unwrap_or_default();
            let line = arr[1].as_str().unwrap_or_default();
            let mut row = Map::new();
            row.insert("timestamp".to_string(), json!(ts_str));
            row.insert("line".to_string(), json!(line));
            if let Some(labels) = stream {
                for (k, v) in labels {
                    if k != "timestamp" && k != "line" {
                        row.insert(k.clone(), v.clone());
                    }
                }
            }
            rows.push(Value::Object(row));
        }
        if rows.len() >= max_rows {
            break;
        }
    }
    Ok(shape_json_rows_to_table(&rows, max_rows))
}

fn parse_elasticsearch_table(parsed: &Value, max_rows: usize) -> Value {
    let hits = parsed
        .get("hits")
        .and_then(|h| h.get("hits"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows: Vec<Value> = hits
        .into_iter()
        .take(max_rows)
        .filter_map(|hit| hit.get("_source").cloned().filter(Value::is_object))
        .collect();
    shape_json_rows_to_table(&rows, max_rows)
}

fn parse_elasticsearch_time_series(
    parsed: &Value,
    max_series: usize,
    max_points: usize,
) -> Result<Value, String> {
    let aggs = parsed
        .get("aggregations")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            "Elasticsearch response contains no aggregations; chart queries require a date_histogram aggregation."
                .to_string()
        })?;
    let mut points = Vec::new();
    let mut series_seen = BTreeSet::new();
    let mut truncated = false;
    collect_es_buckets(
        aggs,
        None,
        &mut series_seen,
        max_series,
        max_points,
        &mut points,
        &mut truncated,
    );
    Ok(json!({
        "data": points,
        "truncated": truncated,
    }))
}

fn collect_es_buckets(
    aggs: &Map<String, Value>,
    series_label: Option<&str>,
    series_seen: &mut BTreeSet<String>,
    max_series: usize,
    max_points: usize,
    points: &mut Vec<Value>,
    truncated: &mut bool,
) {
    for (agg_name, agg_val) in aggs {
        if points.len() >= max_points {
            *truncated = true;
            return;
        }
        let Some(agg_obj) = agg_val.as_object() else {
            continue;
        };
        let Some(buckets) = agg_obj.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            if points.len() >= max_points {
                *truncated = true;
                return;
            }
            let Some(b_obj) = bucket.as_object() else {
                continue;
            };
            let key_as_string = b_obj.get("key_as_string").and_then(Value::as_str);
            let key_ms = b_obj.get("key").and_then(Value::as_i64);
            let is_date_bucket = key_as_string
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some()
                || (key_as_string.is_some() && key_ms.is_some());

            if is_date_bucket {
                let ts = key_as_string
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|d| d.with_timezone(&Utc))
                    .or_else(|| key_ms.and_then(|ms| Utc.timestamp_millis_opt(ms).single()));
                let Some(dt) = ts else {
                    continue;
                };
                // Pick numeric sub-aggregation value, falling back to `doc_count`.
                let value = b_obj
                    .iter()
                    .find_map(|(k, v)| {
                        if matches!(k.as_str(), "key" | "key_as_string" | "doc_count") {
                            return None;
                        }
                        v.get("value").and_then(coerce_finite_f64)
                    })
                    .or_else(|| b_obj.get("doc_count").and_then(coerce_finite_f64));
                let Some(num) = value else {
                    continue;
                };
                let series_key = series_label.unwrap_or(agg_name).to_string();
                if !series_seen.contains(&series_key) {
                    if series_seen.len() >= max_series {
                        *truncated = true;
                        continue;
                    }
                    series_seen.insert(series_key.clone());
                }
                let mut row = Map::new();
                row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
                row.insert("value".to_string(), json!(num));
                if let Some(label) = series_label {
                    let mut attrs = Map::new();
                    attrs.insert("series".to_string(), json!(label));
                    row.insert("attributes".to_string(), Value::Object(attrs));
                }
                points.push(Value::Object(row));
            } else if let Some(term_key) = b_obj.get("key").and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            }) {
                // Nested terms bucket: recurse into sub-aggregations with `series_label = term_key`.
                collect_es_buckets(
                    b_obj,
                    Some(&term_key),
                    series_seen,
                    max_series,
                    max_points,
                    points,
                    truncated,
                );
            }
        }
    }
}

fn traverse_json_path<'a>(root: &'a Value, path: &str) -> Result<&'a Value, String> {
    let mut cur = root;
    for segment in path.split('.').map(str::trim).filter(|s| !s.is_empty()) {
        cur = match cur {
            Value::Object(map) => map
                .get(segment)
                .ok_or_else(|| format!("Field '{segment}' not found along rowsPath '{path}'."))?,
            Value::Array(arr) => {
                let idx: usize = segment.parse().map_err(|_| {
                    format!("Expected numeric array index at '{segment}' in rowsPath '{path}'.")
                })?;
                arr.get(idx).ok_or_else(|| {
                    format!("Array index {idx} out of bounds in rowsPath '{path}'.")
                })?
            }
            _ => {
                return Err(format!(
                    "Cannot traverse '{segment}' in rowsPath '{path}' on a scalar JSON value."
                ))
            }
        };
    }
    Ok(cur)
}

fn shape_json_rows_to_table(rows: &[Value], max_rows: usize) -> Value {
    let truncated = rows.len() > max_rows;
    let slice = &rows[..rows.len().min(max_rows)];
    let mut col_names: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut normalized_rows: Vec<Value> = Vec::with_capacity(slice.len());

    for item in slice {
        if let Some(obj) = item.as_object() {
            for k in obj.keys() {
                if seen.len() < DEFAULT_MAX_TABLE_COLUMNS && seen.insert(k.clone()) {
                    col_names.push(k.clone());
                }
            }
            normalized_rows.push(Value::Object(obj.clone()));
        } else {
            if seen.insert("value".to_string()) {
                col_names.push("value".to_string());
            }
            normalized_rows.push(json!({ "value": item }));
        }
    }

    let columns: Vec<Value> = col_names
        .iter()
        .map(|name| json!({ "name": name, "type": "string" }))
        .collect();

    json!({
        "columns": columns,
        "rows": normalized_rows,
        "truncated": truncated,
    })
}

fn shape_json_rows_to_time_series(
    rows: &[Value],
    ts_field: Option<&str>,
    val_field: Option<&str>,
    series_field: Option<&str>,
    label_fields: &[String],
    max_rows: usize,
) -> Result<Value, String> {
    let truncated = rows.len() > max_rows;
    let mut points = Vec::new();
    for item in rows.iter().take(max_rows) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let (ts_key, ts_val) = match ts_field {
            Some(k) => (k, obj.get(k)),
            None => ["timestamp", "time", "ts", "date", "createdAt", "created_at"]
                .iter()
                .find_map(|k| obj.get(*k).map(|v| (*k, Some(v))))
                .unwrap_or(("timestamp", None)),
        };
        let (val_key, val_raw) = match val_field {
            Some(k) => (k, obj.get(k)),
            None => ["value", "val", "count", "metric", "total"]
                .iter()
                .find_map(|k| obj.get(*k).map(|v| (*k, Some(v))))
                .unwrap_or(("value", None)),
        };

        let Some(dt) = ts_val.and_then(parse_flexible_timestamp) else {
            continue;
        };
        let Some(num) = val_raw.and_then(coerce_finite_f64) else {
            continue;
        };

        let mut row = Map::new();
        row.insert("timestamp".to_string(), json!(dt.to_rfc3339()));
        row.insert("value".to_string(), json!(num));
        let mut attrs = Map::new();
        if let Some(sf) = series_field {
            if let Some(sv) = obj.get(sf) {
                attrs.insert("series".to_string(), sv.clone());
            }
        }
        if !label_fields.is_empty() {
            for lf in label_fields {
                if let Some(lv) = obj.get(lf) {
                    attrs.insert(lf.clone(), lv.clone());
                }
            }
        } else {
            for (k, v) in obj {
                if k != ts_key
                    && k != val_key
                    && k != "timestamp"
                    && k != "value"
                    && series_field != Some(k.as_str())
                {
                    attrs.insert(k.clone(), v.clone());
                }
            }
        }
        if !attrs.is_empty() {
            row.insert("attributes".to_string(), Value::Object(attrs));
        }
        points.push(Value::Object(row));
    }
    Ok(json!({
        "data": points,
        "truncated": truncated,
    }))
}

fn parse_flexible_timestamp(val: &Value) -> Option<DateTime<Utc>> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
                return Some(dt.with_timezone(&Utc));
            }
            if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S") {
                return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
            }
            if let Ok(naive) =
                chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S%.f")
            {
                return Some(DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc));
            }
            if let Ok(num) = trimmed.parse::<f64>() {
                return parse_epoch_number(num);
            }
            None
        }
        Value::Number(n) => n.as_f64().and_then(parse_epoch_number),
        _ => None,
    }
}

fn parse_epoch_number(num: f64) -> Option<DateTime<Utc>> {
    if !num.is_finite() {
        return None;
    }
    let ms = if num.abs() >= 1e12 {
        num.round() as i64
    } else {
        (num * 1000.0).round() as i64
    };
    Utc.timestamp_millis_opt(ms).single()
}

fn coerce_finite_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

/// Helper to decrypt `DataSource.customHeaders` JSON column from PostgreSQL.
pub(crate) fn decrypt_custom_headers<F>(raw: Option<Value>, decrypt: F) -> BTreeMap<String, String>
where
    F: Fn(String) -> String,
{
    let mut out = BTreeMap::new();
    let Some(val) = raw else {
        return out;
    };
    let unwrapped = match val {
        Value::String(s) => {
            let plain = decrypt(s);
            serde_json::from_str::<Value>(&plain).unwrap_or(Value::Null)
        }
        Value::Object(ref map) if map.get("_type").and_then(Value::as_str) == Some("Encrypted") => {
            map.get("value")
                .and_then(Value::as_str)
                .map(|s| decrypt(s.to_string()))
                .and_then(|plain| serde_json::from_str::<Value>(&plain).ok())
                .unwrap_or(Value::Null)
        }
        other => other,
    };
    if let Some(obj) = unwrapped.as_object() {
        for (k, v) in obj {
            let text = match v {
                Value::String(s) => decrypt(s.clone()),
                Value::Null => continue,
                other => other.to_string(),
            };
            if !k.trim().is_empty() {
                out.insert(k.clone(), text);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_next_address_is_tried_only_where_nothing_answered(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let first: IpAddr = "::1".parse()?;
        let second: IpAddr = "127.0.0.1".parse()?;
        let refused =
            || sqlx::Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));

        // Refused at the first address, or silent there until the timeout: the next answers.
        for unanswered in [refused(), sqlx::Error::PoolTimedOut] {
            let mut tried = Vec::new();
            let mut unanswered = Some(unanswered);
            let connected = first_answering(&[first, second], |address| {
                tried.push(address);
                let failure = unanswered.take();
                async move {
                    match failure {
                        Some(failure) => Err(failure),
                        None => Ok(address),
                    }
                }
            })
            .await?;
            assert_eq!(connected, second);
            assert_eq!(tried, [first, second]);
        }

        // A password or a certificate refused at the first is the answer: no other is tried.
        let mut tried = Vec::new();
        let refusal = first_answering(&[first, second], |address| {
            tried.push(address);
            async {
                Err::<IpAddr, _>(sqlx::Error::Protocol(
                    "password authentication failed".to_string(),
                ))
            }
        })
        .await;
        assert!(
            matches!(refusal, Err(sqlx::Error::Protocol(_))),
            "{refusal:?}"
        );
        assert_eq!(tried, [first]);

        // Nothing answers anywhere: why the last did not.
        let none =
            first_answering(&[first, second], |_| async { Err::<IpAddr, _>(refused()) }).await;
        assert!(matches!(none, Err(sqlx::Error::Io(_))), "{none:?}");
        Ok(())
    }

    #[test]
    fn sql_query_guard_allows_safe_queries_and_blocks_writes_and_smuggling() {
        assert!(validate_read_only_sql("SELECT 1").is_ok());
        assert!(validate_read_only_sql("SELECT 'DROP TABLE users' AS note FROM t;").is_ok());
        assert!(validate_read_only_sql("WITH cte AS (SELECT 1 AS a) SELECT a FROM cte").is_ok());
        assert!(validate_read_only_sql("SELECT \"delete\" FROM events -- drop table").is_ok());
        assert!(validate_read_only_sql("EXPLAIN SELECT * FROM metrics").is_ok());

        for bad in [
            "DROP TABLE users",
            "INSERT INTO x VALUES (1)",
            "UPDATE users SET a = 1",
            "DELETE FROM users",
            "SELECT 1; SELECT 2",
            "WITH d AS (DELETE FROM users RETURNING *) SELECT * FROM d",
            "SELECT * INTO outfile_tbl FROM users",
            "SELECT 'a\\' ; DROP TABLE x'",
            "SELECT /* outer /* inner */ */ 1",
            "SELECT /*!50000 DROP TABLE x */ 1",
            "SELECT xp_cmdshell('whoami')",
            "SELECT sp_configure('show advanced options', 1)",
            "SELECT $$DROP TABLE x$$",
        ] {
            assert!(
                validate_read_only_sql(bad).is_err(),
                "expected SqlQueryGuard to reject: {bad}"
            );
        }
    }

    #[test]
    fn macro_replacements_preserve_longer_tokens() {
        let start = Utc.with_ymd_and_hms(2026, 3, 1, 10, 0, 0).single();
        let end = Utc.with_ymd_and_hms(2026, 3, 1, 11, 0, 0).single();
        assert!(start.is_some() && end.is_some());
        if let (Some(s), Some(e)) = (start, end) {
            let sql = apply_sql_time_macros(
                "SELECT * FROM t WHERE ts >= $__startTime AND ms >= $__startTimeMs AND span = $__rangeSeconds",
                s,
                e,
            );
            assert!(sql.contains("'2026-03-01 10:00:00'"), "{sql}");
            assert!(sql.contains(&s.timestamp_millis().to_string()), "{sql}");
            assert!(sql.contains("span = 3600"), "{sql}");

            let prom = apply_grafana_interval_macros(
                "rate(http_requests_total[$__rate_interval]) + avg_over_time(x[$__interval])",
                s,
                e,
                30,
            );
            assert_eq!(
                prom,
                "rate(http_requests_total[120s]) + avg_over_time(x[30s])"
            );
        }
    }

    #[tokio::test]
    async fn resolve_and_validate_url_blocks_cluster_hosts_gke_services_and_metadata() {
        let strict = SsrfPolicy::default();
        for blocked in [
            "http://oneuptime-postgresql:5432/",
            "http://oneuptime-postgresql.default.svc.cluster.local:5432/",
            "http://oneuptime-postgresql.default.svc:5432/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "http://34.118.224.1:5432/",
            "http://34.118.239.254:443/",
        ] {
            let err = resolve_and_validate_url(blocked, &strict).await;
            assert!(
                err.is_err(),
                "expected strict SsrfPolicy to reject {blocked}, got {err:?}"
            );
        }

        // Cloud metadata endpoints stay forbidden even when private networks are enabled.
        let private_allowed = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        assert!(resolve_and_validate_url(
            "http://metadata.google.internal/computeMetadata/v1/",
            &private_allowed
        )
        .await
        .is_err());
    }
}
