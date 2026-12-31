//! The queries of each kind of data source on `LiveDataSourceExecutor`.

use super::answer::{Cell, Rows};
use super::elasticsearch::{
    ask_for_buckets, ask_for_documents, elasticsearch_table, elasticsearch_time_series,
};
use super::prometheus_and_loki::{loki_table, loki_time_series};
use super::rest_api::RestQuery;
use super::rows_read::RowsRead;
use super::sql_cells::{mysql_row, postgres_row, sql_server_row};
use super::*;
use crate::calendar_feed_urls::encode_uri_component;
use crate::state::{DataSourceQueryRequest, DataSourceQueryResult, DataSourceRecord};
use async_trait::async_trait;
use axum::http::{HeaderName, HeaderValue, Method};
use bytes::Bytes;
use futures::TryStreamExt as _;
use ou_data_source_reader::sql_server::{sign_in_at, NoSession, SqlServerClient};
use ou_database_agent::session::{connect_mysql, one_mysql_statement};
use ou_database_agent::statements::SqlReadOnlyDialect;
use ou_http_kit::client::{HttpClientError, PinnedRequest, RetryConfig};
use ou_http_kit::{behind_a_port, AnswerSize, CertificateCheck, Hosts, SsrfPolicy, TlsOptions};
use serde_json::Value;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgDatabaseError, PgErrorPosition};
use sqlx::{Connection as _, Executor as _};
use std::net::IpAddr;
use std::time::{Duration, Instant};
use tiberius::{AuthMethod, Config as TdsConfig, EncryptionLevel};
use tokio::net::TcpStream;
use url::Url;

// ============================================================================
// External Connectors: Prometheus, Loki, Elasticsearch, REST API, ClickHouse, Postgres
// ============================================================================

/// The longest answer that is read of a data source, in bytes.
const MAX_ANSWER_BYTES: usize = 20 * 1024 * 1024;

/// The cursor that a query of PostgreSQL is read through.
const CURSOR: &str = "oneuptime_data_source_cursor";

/// How ClickHouse's refusal of a setting that the login's profile keeps to a range begins.
const OUT_OF_RANGE: &str = "Code: 452";

/// The hosts that a data source may connect to.
struct PermittedHosts<'a>(&'a SsrfPolicy);

#[async_trait]
impl Hosts for PermittedHosts<'_> {
    async fn addresses(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        resolve_and_validate_host(host, port, self.0).await
    }
}

pub(super) struct PinnedHttpRequest<'a> {
    pub(super) method: Method,
    pub(super) url: &'a str,
    pub(super) extra_headers: &'a [(&'a str, &'a str)],
    pub(super) body: Option<Bytes>,
    pub(super) timeout: Duration,
    pub(super) include_default_auth: bool,
    pub(super) certificate_check: CertificateCheck,
    /// How many lines of the answer are read, when not all are.
    pub(super) most_lines: Option<usize>,
}

/// What ClickHouse is asked to hold a query to, always to reading.
#[derive(Debug, Clone, Copy)]
struct ClickHouseSession {
    /// 1 lets the query change no setting, 2 any but this one.
    readonly: u8,
    /// Whether ClickHouse keeps the limits too, and not OneUptime alone.
    has_limits: bool,
}

impl ClickHouseSession {
    const ASKED_FIRST: Self = Self {
        readonly: 1,
        has_limits: true,
    };

    fn settings(self, longest: Duration, max_rows: usize) -> Vec<(&'static str, String)> {
        let mut settings = vec![("readonly", self.readonly.to_string())];
        if self.has_limits {
            settings.extend([
                ("max_execution_time", longest.as_secs().to_string()),
                // One more says that there are more.
                ("max_result_rows", (max_rows + 1).to_string()),
                ("result_overflow_mode", "break".to_string()),
            ]);
        }
        settings
    }

    /// What to ask for after ClickHouse refused this for one of its settings, if there is
    /// something else. Matches strictly anchored ClickHouse exception codes (`Code: 164.` READONLY
    /// or `Code: 452.` SETTING_CONSTRAINT_VIOLATION) so user-supplied error text cannot spoof a
    /// downgrade.
    fn after(mut self, refusal: &str) -> Option<Self> {
        let trimmed = refusal.trim_start();
        let is_readonly_code = trimmed.starts_with("Code: 164.");
        let is_constraint_code = trimmed.starts_with(OUT_OF_RANGE);
        if is_readonly_code && trimmed.contains("Cannot modify 'readonly' setting in readonly mode")
        {
            let is_another = self.readonly != 2;
            self.readonly = 2;
            return is_another.then_some(self);
        }
        let is_of_a_limit = (is_readonly_code && trimmed.contains("setting in readonly mode"))
            || is_constraint_code;
        let is_another = is_of_a_limit && self.has_limits;
        self.has_limits = false;
        is_another.then_some(self)
    }
}

impl LiveDataSourceExecutor {
    pub(super) async fn send_pinned(
        &self,
        source: &DataSourceRecord,
        method: Method,
        url: &str,
        extra_headers: &[(&str, &str)],
        body: Option<Bytes>,
        timeout: Duration,
    ) -> Result<(u16, Bytes), String> {
        self.send_pinned_with_auth(
            source,
            PinnedHttpRequest {
                method,
                url,
                extra_headers,
                body,
                timeout,
                include_default_auth: true,
                certificate_check: CertificateCheck::of_process(),
                most_lines: None,
            },
        )
        .await
    }

    pub(super) async fn send_pinned_with_auth(
        &self,
        source: &DataSourceRecord,
        req: PinnedHttpRequest<'_>,
    ) -> Result<(u16, Bytes), String> {
        let PinnedHttpRequest {
            method,
            url,
            extra_headers,
            body,
            timeout,
            include_default_auth,
            certificate_check,
            most_lines,
        } = req;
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
            request_timeout: timeout,
            max_response_bytes: MAX_ANSWER_BYTES,
            ..RetryConfig::default()
        };
        let request = PinnedRequest {
            method,
            url,
            resolved_ips,
            headers,
            body,
            certificate_check,
            tls_options: TlsOptions::default(),
        };
        let sending = async {
            match most_lines {
                Some(lines) => {
                    request
                        .send_for_lines(&self.ssrf_policy, &retry, lines)
                        .await
                }
                None => request.send(&self.ssrf_policy, &retry).await,
            }
        };
        let resp = tokio::time::timeout(timeout, sending)
            .await
            .map_err(|_| "Request to data source timed out.".to_string())?
            .map_err(|err| {
                let err = HttpClientError::from(err);
                format!("Data source request failed: {err}")
            })?;
        Ok((resp.status.as_u16(), resp.body))
    }

    // -- Prometheus ---------------------------------------------------------

    pub(super) async fn test_prometheus(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Prometheus")?;
        let url = build_url_with_query(&base, "/api/v1/query", &[("query", "1".to_string())])?;
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        let answer = answer_of_prometheus(source, status, &body)?;
        prometheus_data(&answer).map(drop)
    }

    pub(super) async fn query_prometheus(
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
        let is_table = is_table(req);
        let url = if is_table {
            build_url_with_query(
                &base,
                "/api/v1/query",
                &[
                    ("query", query),
                    ("time", format_unix_seconds(req.end_date)),
                ],
            )?
        } else {
            build_url_with_query(
                &base,
                "/api/v1/query_range",
                &[
                    ("query", query),
                    ("start", format_unix_seconds(req.start_date)),
                    ("end", format_unix_seconds(req.end_date)),
                    ("step", step_secs.to_string()),
                ],
            )?
        };
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.query_timeout)
            .await?;
        let answer = answer_of_prometheus(source, status, &body)?;
        let data = prometheus_data(&answer)?;
        let result = if is_table {
            prometheus_table(data, self.max_table_rows)?
        } else {
            prometheus_time_series(data, None, self.most_of_a_chart())?
        };
        Ok(answer_to(req, result))
    }

    // -- Grafana Loki -------------------------------------------------------

    pub(super) async fn test_loki(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Loki")?;
        let url = build_url_with_query(&base, "/loki/api/v1/labels", &[])?;
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(source, status, &body, "Loki")?;
        Ok(())
    }

    pub(super) async fn query_loki(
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
        let mut params = vec![
            ("query", req.query.to_string()),
            ("start", start_ns),
            ("end", end_ns),
            ("step", format!("{step_secs}s")),
        ];
        if is_table(req) {
            // One more than are told, to know whether there are.
            params.push(("limit", (self.max_table_rows + 1).to_string()));
        }
        let url = build_url_with_query(&base, "/loki/api/v1/query_range", &params)?;
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.query_timeout)
            .await?;
        ensure_http_ok(source, status, &body, "Loki")?;
        // What is no JSON is no answer of Loki, which is what the error is to say.
        let answer: JsValue = js_json::from_slice(&body).unwrap_or_default();
        let result = if is_table(req) {
            loki_table(&answer, self.max_table_rows)?
        } else {
            loki_time_series(&answer, self.most_of_a_chart())?
        };
        Ok(answer_to(req, result))
    }

    // -- Elasticsearch ------------------------------------------------------

    pub(super) async fn test_elasticsearch(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Elasticsearch")?;
        let url = format!("{}/", base.trim_end_matches('/'));
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(source, status, &body, "Elasticsearch")?;
        Ok(())
    }

    pub(super) async fn query_elasticsearch(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let base = required_http_url(source, "Elasticsearch")?;
        let expanded = apply_elasticsearch_time_macros(req.query, req.start_date, req.end_date);
        let search: JsValue = js_json::from_str(&expanded).map_err(|err| {
            format!(
                "Query is not valid JSON: {err}. Elasticsearch queries must be a single Query DSL \
                 JSON object."
            )
        })?;
        let JsValue::Object(mut search) = search else {
            return Err(
                "Query must be a JSON object (Elasticsearch Query DSL), not an array or primitive \
                 value."
                    .to_string(),
            );
        };
        if is_table(req) {
            ask_for_documents(&mut search, self.max_table_rows);
        } else {
            ask_for_buckets(&mut search);
        }

        let index = source
            .additional_options
            .as_ref()
            .and_then(|opts| opts.get("elasticsearchIndex"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|index| !index.is_empty());
        let url = format!(
            "{}/{}/_search",
            base.trim_end_matches('/'),
            encode_uri_component(index.unwrap_or("*"))
        );
        let payload = Bytes::from(js_json::stringify(&search.into()));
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
        ensure_http_ok(source, status, &body, "Elasticsearch")?;
        let answer: JsValue = js_json::from_slice(&body).map_err(|_| {
            format!(
                "Elasticsearch returned a non-JSON response (HTTP {status}): {}",
                start_of_answer(source, &body, ERROR_TEXT_MAX_CHARS)
            )
        })?;
        let result = if is_table(req) {
            elasticsearch_table(&answer, self.max_table_rows)?
        } else {
            elasticsearch_time_series(&answer, self.most_of_a_chart())?
        };
        Ok(answer_to(req, result))
    }

    // -- REST API -----------------------------------------------------------

    pub(super) async fn test_rest_api(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "REST API")?;
        let (status, body) = self
            .send_pinned(source, Method::GET, &base, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(source, status, &body, "REST API")?;
        Ok(())
    }

    pub(super) async fn query_rest_api(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let base = required_http_url(source, "REST API")?;
        let query: JsValue = js_json::from_str(req.query).map_err(|err| {
            format!("Query must be valid JSON (a request descriptor object): {err}")
        })?;
        let query = RestQuery::read(&query)?;
        if !is_table(req) {
            query.chart_fields()?;
        }

        let with_times =
            |text: &str| apply_elasticsearch_time_macros(text, req.start_date, req.end_date);
        let url = format!("{}{}", base.trim_end_matches('/'), with_times(&query.path));
        let sent = (query.body.as_deref())
            .filter(|_| query.method == Method::POST)
            .map(|body| Bytes::from(with_times(body)));
        let headers: &[_] = match &sent {
            Some(_) => &[("content-type", "application/json")],
            None => &[],
        };
        let (status, body) = self
            .send_pinned(
                source,
                query.method.clone(),
                &url,
                headers,
                sent,
                self.query_timeout,
            )
            .await?;
        ensure_http_ok(source, status, &body, "REST API")?;
        let answer: JsValue = js_json::from_slice(&body).map_err(|_| {
            format!(
                "Data source did not return JSON (HTTP {status}). Response starts with: {}",
                start_of_answer(source, &body, 200)
            )
        })?;
        let result = if is_table(req) {
            query.table(&answer, self.max_table_rows)?
        } else {
            query.time_series(&answer, self.max_time_series_rows)?
        };
        Ok(answer_to(req, result))
    }

    // -- External ClickHouse ------------------------------------------------

    pub(super) fn clickhouse_http_url(&self, source: &DataSourceRecord) -> Result<String, String> {
        let trimmed = source.endpoint.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            let parsed = Url::parse(trimmed)
                .map_err(|_| "ClickHouse data source URL is invalid.".to_string())?;
            if parsed.host_str().is_none()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
                || !parsed.username().is_empty()
                || parsed.password().is_some()
            {
                return Err(
                    "ClickHouse data source URL must not contain query parameters, fragments, or embedded credentials."
                        .to_string(),
                );
            }
            return Ok(trimmed.trim_end_matches('/').to_string());
        }
        let (host, port) = database_host_port(source, 8123)?;
        let ssl = option_bool(source.additional_options.as_ref(), "sslEnabled").unwrap_or(false);
        let scheme = if ssl { "https" } else { "http" };
        let host_authority = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host
        };
        Ok(format!("{scheme}://{host_authority}:{port}"))
    }

    /// Always checked, unless the data source's options switch that off, as Node's connector had
    /// it.
    fn clickhouse_certificate_check(source: &DataSourceRecord) -> CertificateCheck {
        match option_bool(source.additional_options.as_ref(), "sslRejectUnauthorized") {
            Some(false) => CertificateCheck::Skipped,
            _ => CertificateCheck::Required,
        }
    }

    pub(super) fn clickhouse_auth_headers(
        &self,
        source: &DataSourceRecord,
    ) -> Vec<(&'static str, String)> {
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

    /// Asked as a widget's query is, so that a login which passes can be used.
    pub(super) async fn test_clickhouse(&self, source: &DataSourceRecord) -> Result<(), String> {
        self.ask_clickhouse(
            source,
            "SELECT 1",
            self.max_table_rows,
            self.connect_timeout,
        )
        .await
        .map(drop)
    }

    pub(super) async fn query_clickhouse(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let sql = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        validate_read_only_sql_for_dialect(&sql, SqlReadOnlyDialect::ClickHouse)?;
        let max_rows = self.most_rows(req);
        let rows = self
            .ask_clickhouse(source, &sql, max_rows, self.query_timeout)
            .await?;
        answer_of_rows(req, rows)
    }

    /// The first `max_rows` rows of what ClickHouse answers to `sql` within `timeout`, and whether
    /// there are more.
    async fn ask_clickhouse(
        &self,
        source: &DataSourceRecord,
        sql: &str,
        max_rows: usize,
        timeout: Duration,
    ) -> Result<Rows, String> {
        let base = self.clickhouse_http_url(source)?;
        let ch_headers = self.clickhouse_auth_headers(source);
        let header_refs: Vec<(&str, &str)> =
            ch_headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let query_body = Bytes::copy_from_slice(sql.as_bytes());
        let until = Instant::now() + timeout;
        let mut session = ClickHouseSession::ASKED_FIRST;
        let body = loop {
            let mut params = session.settings(self.query_timeout, max_rows);
            // Written behind the query, it would be part of a comment that the query ends with.
            params.push(("default_format", "JSONEachRow".to_string()));
            if let Some(ref db) = source.database_name {
                if !db.trim().is_empty() {
                    params.push(("database", db.trim().to_string()));
                }
            }
            let request_url = build_url_with_query(&base, "/", &params)?;
            let (status, body) = self
                .send_pinned_with_auth(
                    source,
                    PinnedHttpRequest {
                        method: Method::POST,
                        url: &request_url,
                        extra_headers: &header_refs,
                        body: Some(query_body.clone()),
                        timeout: until.saturating_duration_since(Instant::now()),
                        include_default_auth: false,
                        certificate_check: Self::clickhouse_certificate_check(source),
                        most_lines: Some(max_rows + 1),
                    },
                )
                .await?;
            match ensure_http_ok(source, status, &body, "ClickHouse") {
                Ok(()) => break body,
                Err(refusal) => {
                    if session.after(&String::from_utf8_lossy(&body)).is_none() {
                        return Err(refusal);
                    }
                    // Confirm with static `SELECT 1` that the ClickHouse login profile itself
                    // rejected these settings (never downgrade due to user-controlled SQL errors).
                    let (probe_status, probe_body) = self
                        .send_pinned_with_auth(
                            source,
                            PinnedHttpRequest {
                                method: Method::POST,
                                url: &request_url,
                                extra_headers: &header_refs,
                                body: Some(Bytes::from_static(b"SELECT 1")),
                                timeout: until.saturating_duration_since(Instant::now()),
                                include_default_auth: false,
                                certificate_check: Self::clickhouse_certificate_check(source),
                                most_lines: Some(2),
                            },
                        )
                        .await?;
                    let probe_next = session.after(&String::from_utf8_lossy(&probe_body));
                    if ensure_http_ok(source, probe_status, &probe_body, "ClickHouse").is_ok() {
                        return Err(refusal);
                    }
                    let Some(probe_next) = probe_next else {
                        return Err(refusal);
                    };
                    session = probe_next;
                }
            }
        };
        let text = String::from_utf8_lossy(&body);
        let mut rows = RowsRead::up_to(max_rows);
        let mut rest = text.trim_start();
        while !rest.is_empty() {
            let (line, after) = rest.split_once('\n').unwrap_or((rest, ""));
            let Ok(JsValue::Object(row)) = js_json::from_str(line) else {
                return Err(no_row_of_clickhouse(source, rest));
            };
            let cells = row.into_iter();
            let cells = cells.map(|(name, value)| (name, Cell::Json(value)));
            if !rows.keep(cells.collect()) {
                break;
            }
            rest = after.trim_start();
        }
        rows.into_rows()
    }

    // -- External PostgreSQL ------------------------------------------------

    pub(super) async fn connect_postgres(
        &self,
        source: &DataSourceRecord,
    ) -> Result<PgConnection, String> {
        let (host, port) = database_host_port(source, 5432)?;
        let ips = resolve_and_validate_host(&host, port, &self.ssrf_policy).await?;
        if ips.is_empty() {
            return Err("Could not resolve host for PostgreSQL.".to_string());
        }
        let options = postgres_options_of(source, &host, port);
        // Dialed only at an address the egress guard approved (`hostaddr`), never by the host
        // name again: a name that resolves public for the check and internal a moment later
        // (DNS rebinding) is never reached. The name is still the one a checked certificate
        // must name, as Node's `pg`, connecting by name, checked it.
        let connecting = ou_postgres_relay::connect_at(&options, &ips);
        tokio::time::timeout(self.connect_timeout, connecting)
            .await
            .map_err(|_| "Connection to PostgreSQL timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "Could not connect to PostgreSQL data source: {}",
                    sanitize_sql_error(&format_postgres_error(&err, None), source)
                )
            })
    }

    pub(super) async fn test_postgres(&self, source: &DataSourceRecord) -> Result<(), String> {
        let mut conn = self.connect_postgres(source).await?;
        let select = sqlx::query("SELECT 1").execute(&mut conn);
        let res = tokio::time::timeout(self.connect_timeout, select).await;
        let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, conn.close()).await;
        match res {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => Err(format!(
                "PostgreSQL health check failed: {}",
                sanitize_sql_error(&format_postgres_error(&err, None), source)
            )),
            Err(_) => Err("PostgreSQL health check timed out.".to_string()),
        }
    }

    pub(super) async fn query_postgres(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let sql = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        let head = validate_read_only_sql_for_dialect(&sql, SqlReadOnlyDialect::Postgres)?;
        let sql_clean = sql.trim().trim_end_matches(';');

        let mut conn = self.connect_postgres(source).await?;
        let read = read_postgres(&mut conn, &head, sql_clean, self.most_rows(req));
        let res = tokio::time::timeout(self.query_timeout, read).await;
        let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, conn.close()).await;
        let rows = match res {
            Ok(Ok(rows)) => rows,
            Ok(Err(err)) => {
                let query_ctx = err.user_sql_offset.map(|offset| (sql_clean, offset));
                return Err(format!(
                    "PostgreSQL query failed: {}",
                    sanitize_sql_error(&format_postgres_error(&err.error, query_ctx), source)
                ));
            }
            Err(_) => return Err("PostgreSQL query timed out.".to_string()),
        };
        answer_of_rows(req, rows.into_rows()?)
    }

    // -- MySQL (`sqlx::mysql`, read-only transaction + row limit) -----------

    pub(super) async fn connect_mysql(
        &self,
        source: &DataSourceRecord,
    ) -> Result<(MySqlConnection, AnswerSize), String> {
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
        if ips.is_empty() {
            return Err("Could not resolve host for MySQL.".to_string());
        }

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
        let base_opts = build_mysql_connect_options(
            host,
            port,
            source.database_name.as_deref(),
            source.username.as_deref(),
            source.password.as_deref(),
            ssl_enabled,
            reject_unauthorized,
        );
        let timeout = self.connect_timeout;
        let size = AnswerSize::of_a_row();
        let connected = first_answering(&ips, |ip| {
            let (opts, size) = (base_opts.clone(), size.clone());
            async move {
                let connect = async {
                    let server = TcpStream::connect((ip, port)).await?;
                    let _ = server.set_nodelay(true);
                    let port = behind_a_port(server, size).await?;
                    connect_mysql(&opts.host("127.0.0.1").port(port)).await
                };
                tokio::time::timeout(timeout, connect)
                    .await
                    .map_err(|_| sqlx::Error::PoolTimedOut)?
            }
        })
        .await;
        let connection = connected.map_err(|err| {
            if matches!(err, sqlx::Error::PoolTimedOut) {
                "Connection to MySQL timed out.".to_string()
            } else {
                format!(
                    "Could not connect to MySQL: {}",
                    sanitize_sql_error(&err.to_string(), source)
                )
            }
        })?;
        Ok((connection, size))
    }

    pub(super) async fn test_mysql(&self, source: &DataSourceRecord) -> Result<(), String> {
        let (mut conn, _) = self.connect_mysql(source).await?;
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

    pub(super) async fn query_mysql(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let with_macros = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        validate_read_only_sql_for_dialect(&with_macros, SqlReadOnlyDialect::MySql)?;
        let final_sql = with_macros.trim().trim_end_matches(';');
        let max_rows = self.most_rows(req);
        let fetch_limit = max_rows + 1;

        let (mut conn, size) = self.connect_mysql(source).await?;
        let timeout_ms = self.query_timeout.as_millis();

        let query_res: Result<RowsRead, String> = async {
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
                let statement = one_mysql_statement(&mut conn, final_sql).await?;
                let mut stream = conn.fetch(statement);
                let mut rows = RowsRead::up_to(max_rows);
                while let Some(row) = stream.try_next().await? {
                    size.row_is_read();
                    if !rows.keep(mysql_row(&row)) {
                        break;
                    }
                }
                Ok::<_, sqlx::Error>(rows)
            };
            match tokio::time::timeout(self.query_timeout, read_fut).await {
                Ok(Ok(rows)) => Ok(rows),
                Ok(Err(err)) => Err(size.refusal().unwrap_or_else(|| {
                    format!(
                        "MySQL query failed: {}",
                        sanitize_sql_error(&err.to_string(), source)
                    )
                })),
                Err(_) => Err("MySQL query timed out.".to_string()),
            }
        }
        .await;

        // Best-effort rollback and close, unless there is much left to be read before them.
        let is_broken_off = matches!(&query_res, Ok(rows) if rows.are_refused());
        if !is_broken_off {
            let _ = tokio::time::timeout(
                SQL_TEARDOWN_TIMEOUT,
                conn.execute(sqlx::raw_sql("ROLLBACK")),
            )
            .await;
            let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, conn.close()).await;
        }

        answer_of_rows(req, query_res?.into_rows()?)
    }

    // -- Microsoft SQL Server (`tiberius` TDS 7.3, rolled-back txn) ---------

    pub(super) async fn connect_sql_server(
        &self,
        source: &DataSourceRecord,
    ) -> Result<(SqlServerClient, AnswerSize), String> {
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
        let hosts = PermittedHosts(&self.ssrf_policy);
        let addresses = hosts.addresses(host, port).await?;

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

        let size = AnswerSize::of_a_row();
        let open_fut = sign_in_at(tds, (host, port, addresses), &hosts, &size);
        let client = tokio::time::timeout(self.connect_timeout, open_fut)
            .await
            .map_err(|_| "Connection to Microsoft SQL Server timed out.".to_string())?
            .map_err(|refused| match refused {
                NoSession::Unreached(why) => format!("Could not reach Microsoft SQL Server: {why}"),
                NoSession::Refused(why) => {
                    format!("Could not connect to Microsoft SQL Server: {why}")
                }
            })
            .map_err(|msg| sanitize_sql_error(&msg, source))?;
        Ok((client, size))
    }

    pub(super) async fn execute_sql_server_readonly(
        &self,
        source: &DataSourceRecord,
        sql: &str,
        max_rows: usize,
    ) -> Result<Rows, String> {
        let (mut client, size) = self.connect_sql_server(source).await?;
        let mut txn_begun = false;

        let res: Result<Rows, String> = async {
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

            // One more than are told, to know whether there are.
            let rowcount_sql = format!("SET ROWCOUNT {}", max_rows + 1);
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
                let mut stream = client.simple_query(sql).await?.into_row_stream();
                let mut rows = RowsRead::up_to(max_rows);
                while let Some(row) = stream.try_next().await? {
                    size.row_is_read();
                    // The rows of the first result. What comes after it is only read to its end.
                    if row.result_index() == 0 && !rows.keep(sql_server_row(&row)) {
                        break;
                    }
                }
                Ok::<_, tiberius::error::Error>(rows)
            })
            .await
            .map_err(|_| "Microsoft SQL Server query timed out.".to_string())?
            .map_err(|err| {
                size.refusal().unwrap_or_else(|| {
                    format!(
                        "Microsoft SQL Server query failed: {}",
                        sanitize_sql_error(&err.to_string(), source)
                    )
                })
            })?;

            rows.into_rows()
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

    pub(super) async fn test_sql_server(&self, source: &DataSourceRecord) -> Result<(), String> {
        let _ = self
            .execute_sql_server_readonly(source, "SELECT 1", 0)
            .await?;
        Ok(())
    }

    pub(super) async fn query_sql_server(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let final_sql = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        validate_read_only_sql_for_dialect(&final_sql, SqlReadOnlyDialect::MsSql)?;
        let rows = self
            .execute_sql_server_readonly(source, final_sql.trim(), self.most_rows(req))
            .await?;
        answer_of_rows(req, rows)
    }
}

/// How to connect to the PostgreSQL data source at `host`. Every login, database, application, and
/// TLS setting comes from the source itself, never from host `PG*` environment variables or
/// password files.
fn postgres_options_of(source: &DataSourceRecord, host: &str, port: u16) -> PgConnectOptions {
    // Without a name PostgreSQL would look for a database that is called as the login.
    let database = source.database_name.as_deref().map(str::trim);
    let database = database.filter(|name| !name.is_empty());
    let username = source.username.as_deref().unwrap_or_default();
    ou_postgres_relay::clean_options()
        .host(host)
        .port(port)
        .username(username)
        .password(source.password.as_deref().unwrap_or_default())
        .database(database.unwrap_or("postgres"))
        .application_name("")
        .ssl_mode(postgres_ssl_mode(source.additional_options.as_ref()))
        .statement_cache_capacity(0)
        .options([
            ("default_transaction_read_only", "on"),
            ("statement_timeout", "30000"),
        ])
}

/// The answer of Prometheus as JSON.
fn answer_of_prometheus(
    source: &DataSourceRecord,
    status: u16,
    body: &[u8],
) -> Result<JsValue, String> {
    ensure_http_ok(source, status, body, "Prometheus")?;
    js_json::from_slice(body).map_err(|_| {
        format!(
            "Prometheus returned a non-JSON response (HTTP {status}): {}",
            start_of_answer(source, body, 200)
        )
    })
}

/// Error from [`read_postgres`] paired with the character offset at which the user's SQL starts
/// inside the statement sent to PostgreSQL, when the error came from that statement.
struct PgReadError {
    error: sqlx::Error,
    user_sql_offset: Option<usize>,
}

/// Converts a 1-based PostgreSQL `P` (cursor position) index into a 1-based `(line, column)`
/// inside `sql`, subtracting any wrapper `prefix_chars` (such as `DECLARE ... CURSOR FOR `).
fn query_line_and_column(
    sql: &str,
    pos_1_based: usize,
    prefix_chars: usize,
) -> Option<(usize, usize)> {
    if pos_1_based <= prefix_chars {
        return None;
    }
    let offset = pos_1_based - prefix_chars - 1;
    let total_chars = sql.chars().count();
    if offset > total_chars {
        return None;
    }
    let mut line = 1usize;
    let mut column = 1usize;
    let mut chars = sql.chars().take(offset).peekable();
    while let Some(ch) = chars.next() {
        if ch == '\n' {
            line += 1;
            column = 1;
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    Some((line, column))
}

/// Formats a PostgreSQL `sqlx::Error` using PostgreSQL's own message (dropping sqlx's
/// `"error returned from database: "` prefix and the server's C source-code `L` line number),
/// appending the query's `(line L, column C)` when PostgreSQL reports a `P` cursor position.
fn format_postgres_error(err: &sqlx::Error, query: Option<(&str, usize)>) -> String {
    match err {
        sqlx::Error::Database(db_err) => {
            let message = db_err.message();
            if let Some((sql, prefix_chars)) = query {
                if let Some(pg_err) = db_err.try_downcast_ref::<PgDatabaseError>() {
                    if let Some(PgErrorPosition::Original(pos)) = pg_err.position() {
                        if let Some((line, column)) = query_line_and_column(sql, pos, prefix_chars)
                        {
                            return format!("{message} (line {line}, column {column})");
                        }
                    }
                }
            }
            message.to_string()
        }
        other => other.to_string(),
    }
}

/// Reads up to `max_rows` rows of a query that begins with `head`. A cursor gives them as text,
/// what PostgreSQL prints of a value whatever its type is. `SHOW` and `EXPLAIN`, whose cells are
/// texts, have none.
async fn read_postgres(
    conn: &mut PgConnection,
    head: &str,
    sql: &str,
    max_rows: usize,
) -> Result<RowsRead, PgReadError> {
    let mut read = if matches!(head, "SELECT" | "WITH") {
        // The login may have a way of its own to write dates; how it reads them stays.
        let start = "START TRANSACTION READ ONLY; SET LOCAL DateStyle TO ISO";
        conn.execute(sqlx::raw_sql(start))
            .await
            .map_err(|error| PgReadError {
                error,
                user_sql_offset: None,
            })?;
        // Sent as one statement, so that it can hold no other.
        let prefix = format!("DECLARE {CURSOR} NO SCROLL CURSOR FOR ");
        let prefix_chars = prefix.chars().count();
        let declare = format!("{prefix}{sql}");
        let declare = sqlx::query(sqlx::AssertSqlSafe(declare)).persistent(false);
        conn.execute(declare).await.map_err(|error| PgReadError {
            error,
            user_sql_offset: Some(prefix_chars),
        })?;
        // One more than are told, to know whether there are.
        let fetch = format!("FETCH FORWARD {} FROM {CURSOR}", max_rows + 1);
        conn.fetch(sqlx::raw_sql(sqlx::AssertSqlSafe(fetch)))
    } else {
        conn.fetch(sqlx::query(sqlx::AssertSqlSafe(sql)).persistent(false))
    };
    let fetch_offset = (!matches!(head, "SELECT" | "WITH")).then_some(0);
    let mut rows = RowsRead::up_to(max_rows);
    while let Some(row) = read.try_next().await.map_err(|error| PgReadError {
        error,
        user_sql_offset: fetch_offset,
    })? {
        if !rows.keep(postgres_row(&row)) {
            break;
        }
    }
    Ok(rows)
}

/// What `rest`, of an answer of ClickHouse and no row, says. An error that ends an answer after
/// it began stands behind the rows.
fn no_row_of_clickhouse(source: &DataSourceRecord, rest: &str) -> String {
    let error = rest.find("Code: ").and_then(|at| rest[at..].lines().next());
    match error {
        Some(error) => format!(
            "ClickHouse stopped before the end of its answer: {}",
            start_of_answer(source, error.as_bytes(), ERROR_TEXT_MAX_CHARS)
        ),
        None => "ClickHouse did not answer with rows in JSONEachRow. If the query names a \
                 FORMAT, leave it out."
            .to_string(),
    }
}

/// Builds `MySqlConnectOptions` preserving `host` for TLS SNI and certificate
/// identity verification (`VerifyIdentity`) while letting callers dial each
/// SSRF-validated IP directly via `.host(&ip.to_string())`.
pub(crate) fn build_mysql_connect_options(
    host: &str,
    port: u16,
    database: Option<&str>,
    username: Option<&str>,
    password: Option<&str>,
    ssl_enabled: bool,
    reject_unauthorized: bool,
) -> MySqlConnectOptions {
    let ssl_mode = match (ssl_enabled, reject_unauthorized) {
        (false, _) => MySqlSslMode::Disabled,
        (true, true) => MySqlSslMode::VerifyIdentity,
        (true, false) => MySqlSslMode::Required,
    };
    let sni_host = host.trim().trim_matches(['[', ']']);
    let mut opts = MySqlConnectOptions::new()
        .host(sni_host)
        .port(port)
        .tls_sni_servername(sni_host)
        .ssl_mode(ssl_mode)
        .set_names(false)
        .statement_cache_capacity(0);
    if let Some(db) = database.map(str::trim).filter(|s| !s.is_empty()) {
        opts = opts.database(db);
    }
    if let Some(user) = username.filter(|s| !s.is_empty()) {
        opts = opts.username(user);
    }
    if let Some(pass) = password {
        opts = opts.password(pass);
    }
    opts
}

/// Redacts sensitive connection credentials from SQL driver errors before
/// returning them to callers (`SqlResultShaper.sanitizeError`).
pub fn sanitize_sql_error(raw: &str, source: &DataSourceRecord) -> String {
    truncate_chars(&without_secrets(raw, source), ERROR_TEXT_MAX_CHARS)
}

/// What an error shows in place of a secret of its connection.
const REDACTED: &str = "[REDACTED]";

/// `raw` without what `source` is connected to with.
pub(super) fn without_secrets(raw: &str, source: &DataSourceRecord) -> String {
    let secrets = [source.password.as_deref(), source.api_token.as_deref()];
    // A shorter one is no secret, and stands in many words.
    let headers = source.custom_headers.values().map(String::as_str);
    let headers = headers.filter(|value| value.len() >= 4);
    let mut cleaned = raw.to_string();
    for secret in secrets.into_iter().flatten().chain(headers) {
        if !secret.is_empty() {
            cleaned = cleaned.replace(secret, REDACTED);
        }
    }
    let names = [source.database_host.as_deref(), source.username.as_deref()];
    for name in names.into_iter().flatten().filter(|name| !name.is_empty()) {
        cleaned = without_name(&cleaned, name);
    }
    cleaned
}

/// `text` without the host or the user called `name`. One that is a plain word, such as `sa`,
/// stands in other words too: those stay as they are.
fn without_name(text: &str, name: &str) -> String {
    let is_of_a_word = |letter: char| letter.is_alphanumeric() || letter == '_';
    if !name.chars().all(is_of_a_word) {
        return text.replace(name, REDACTED);
    }
    let mut cleaned = String::with_capacity(text.len());
    let mut taken = 0;
    for (start, _) in text.match_indices(name) {
        let end = start + name.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if !before.into_iter().chain(after).any(is_of_a_word) {
            cleaned.push_str(&text[taken..start]);
            cleaned.push_str(REDACTED);
            taken = end;
        }
    }
    cleaned.push_str(&text[taken..]);
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::DataSourceExecutor as _;
    use axum::routing::{any, get, post};
    use axum::Router;
    use chrono::{DateTime, TimeZone as _, Utc};
    use ou_http_kit::SsrfPolicy;
    use ou_testkit::{
        or_skip, run_detached, service_url, unique_name, CancelledOrders, ClickHouseServer,
        FreshMySql, MySqlLogin, TestMySqlDatabase, TestPgRole, TestkitError, PG_URL_VAR,
    };
    use ou_tls::testing::{Certificate, Server, Speaks, Wanted};
    use serde_json::json;
    use sqlx::ConnectOptions as _;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn permissive_executor(timeout_ms: u64) -> LiveDataSourceExecutor {
        let mut exec = LiveDataSourceExecutor::new(
            None,
            SsrfPolicy {
                allow_private_networks: true,
                allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                    .into_iter()
                    .collect(),
                ..SsrfPolicy::default()
            },
        );
        exec.connect_timeout = Duration::from_millis(timeout_ms);
        exec.query_timeout = Duration::from_millis(timeout_ms);
        exec
    }

    fn base_source(kind: &str, endpoint: &str) -> DataSourceRecord {
        DataSourceRecord {
            id: "ds-1".to_string(),
            project_id: "proj-1".to_string(),
            name: "Test Source".to_string(),
            data_source_type: kind.to_string(),
            endpoint: endpoint.to_string(),
            ..DataSourceRecord::default()
        }
    }

    fn query_req<'a>(
        query: &'a str,
        result_kind: &'a str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> DataSourceQueryRequest<'a> {
        DataSourceQueryRequest {
            project_id: "proj-1",
            source: None,
            query,
            start_date: start,
            end_date: end,
            step_in_seconds: Some(60),
            result_kind,
            service_ids: None,
            excluded_service_ids: None,
            series_labels: None,
        }
    }

    #[test]
    fn a_postgresql_source_signs_in_with_what_it_names_alone() {
        let mut source = base_source("PostgreSQL", "");
        for (username, expected_user) in [
            (None, ""),
            (Some(""), ""),
            (Some("source_reader"), "source_reader"),
        ] {
            for (password, sent) in [
                (None, ""),
                (Some(""), ""),
                (Some("of-the-source"), "of-the-source"),
            ] {
                source.username = username.map(str::to_string);
                source.password = password.map(str::to_string);
                let options = postgres_options_of(&source, "db.example.com", 5432);
                let told = format!("{options:?}");
                assert_eq!(options.get_username(), expected_user, "{told}");
                assert!(
                    told.contains(&format!("password: Some({sent:?})")),
                    "{told}"
                );
                assert_eq!(options.get_database(), Some("postgres"), "{told}");
                assert_eq!(options.get_application_name(), Some(""), "{told}");
                let url = options.to_url_lossy();
                for key in ["sslrootcert", "sslcert", "sslkey"] {
                    let value = url
                        .query_pairs()
                        .find(|(k, _)| k == key)
                        .map(|(_, v)| v.into_owned())
                        .unwrap_or_default();
                    assert!(
                        value.is_empty(),
                        "{key} must not inherit process TLS files: {value:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn http_connectors_cover_non_json_rest_paths_timeout_and_headers() -> TestResult {
        let app = Router::new()
            .route("/bad-json/api/v1/query", get(|| async { "not-json" }))
            .route("/bad-json/api/v1/query_range", get(|| async { "not-json" }))
            .route(
                "/bad-json/loki/api/v1/query_range",
                get(|| async { "not-json" }),
            )
            .route("/bad-json/{index}/_search", post(|| async { "not-json" }))
            .route(
                "/rest/items",
                get(|| async { r#"[{"t":1700000000,"v":1.5}]"# }),
            )
            .route("/rest/bad", get(|| async { "plain-text for ch_pass" }))
            .route(
                "/rest/large",
                get(|| async { format!(r#"[{{"note":"{}"}}]"#, "x".repeat(4_000_000)) }),
            )
            .route("/rest/obj", post(|| async { r#"{"not_an_array":1}"# }))
            .route("/ch/", post(|| async { "{bad-json-line\n" }))
            .route(
                "/slow",
                any(|| async {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    "ok"
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let exec = permissive_executor(150);
        let base = format!("http://{addr}");
        let start = Utc
            .with_ymd_and_hms(2026, 12, 22, 0, 0, 0)
            .single()
            .ok_or("start")?;
        let end = Utc
            .with_ymd_and_hms(2026, 12, 22, 1, 0, 0)
            .single()
            .ok_or("end")?;

        // Invalid header name & timeout on send_pinned_with_auth.
        let src = base_source("REST API", &base);
        let bad_hdr = exec
            .send_pinned(
                &src,
                Method::GET,
                &format!("{base}/rest/items"),
                &[("bad header\nname", "v")],
                None,
                Duration::from_millis(150),
            )
            .await;
        assert!(bad_hdr.is_err());

        let timed_out = exec
            .send_pinned(
                &src,
                Method::GET,
                &format!("{base}/slow"),
                &[],
                None,
                Duration::from_millis(50),
            )
            .await;
        assert!(timed_out.is_err());

        // Responses that are no JSON, from Prometheus, Loki, Elasticsearch.
        let prom = base_source("Prometheus", &format!("{base}/bad-json"));
        assert!(exec.test_prometheus(&prom).await.is_err());
        assert!(exec
            .query_prometheus(&prom, &query_req("up", "TimeSeries", start, end))
            .await
            .is_err());
        assert!(exec
            .query_prometheus(&prom, &query_req("up", "Table", start, end))
            .await
            .is_err());

        let loki = base_source("Loki", &format!("{base}/bad-json"));
        assert!(exec
            .query_loki(&loki, &query_req("{job=\"a\"}", "Table", start, end))
            .await
            .is_err());

        // Elasticsearch: every index (no elasticsearchIndex option) + non-JSON.
        let es = base_source("Elasticsearch", &format!("{base}/bad-json"));
        let refused = exec
            .query_elasticsearch(&es, &query_req("{}", "Table", start, end))
            .await;
        assert_eq!(
            refused.err().as_deref(),
            Some("Elasticsearch returned a non-JSON response (HTTP 200): not-json")
        );

        // REST API: invalid JSON, non-object JSON, rowsPath = None resolving directly to root
        // JSON array, a long answer, non-JSON, string POST body, and non-array rowsPath error.
        let rest_root = base_source("REST API", &format!("{base}/rest"));
        assert!(exec
            .query_rest_api(&rest_root, &query_req("not-json", "Table", start, end))
            .await
            .is_err());
        assert!(exec
            .query_rest_api(&rest_root, &query_req("[1,2]", "Table", start, end))
            .await
            .is_err());
        let rest_ok = exec
            .query_rest_api(
                &rest_root,
                &query_req(r#"{"path":"/items","method":"GET"}"#, "Table", start, end),
            )
            .await?;
        assert_eq!(rest_ok.result_kind, "Table");
        // As long as the documentation says that an answer may be.
        let long = permissive_executor(15_000)
            .query_rest_api(
                &rest_root,
                &query_req(r#"{"path":"/large"}"#, "Table", start, end),
            )
            .await?;
        let note = long.result["rows"][0]["note"].as_str();
        assert_eq!(note.map(str::len), Some(4_000_000));
        let secret = DataSourceRecord {
            password: Some("ch_pass".to_string()),
            ..rest_root.clone()
        };
        let refused = exec
            .query_rest_api(
                &secret,
                &query_req(r#"{"path":"/bad","method":"GET"}"#, "Table", start, end),
            )
            .await;
        assert_eq!(
            refused.err().as_deref(),
            Some(
                "Data source did not return JSON (HTTP 200). Response starts with: plain-text for \
                 [REDACTED]"
            )
        );
        assert!(exec
            .query_rest_api(
                &rest_root,
                &query_req(
                    r#"{"path":"/obj","method":"POST","body":"{\"k\":\"v\"}"}"#,
                    "Table",
                    start,
                    end
                ),
            )
            .await
            .is_err());

        // ClickHouse: auth headers, database_name param, host:port HTTPS URL, invalid JSONEachRow.
        let mut ch = base_source("ClickHouse", &format!("{base}/ch"));
        ch.username = Some("ch_user".to_string());
        ch.password = Some("ch_pass".to_string());
        ch.database_name = Some("analytics".to_string());
        let auth_hdrs = exec.clickhouse_auth_headers(&ch);
        assert_eq!(auth_hdrs.len(), 2);
        assert!(exec
            .query_clickhouse(&ch, &query_req("SELECT 1", "Table", start, end))
            .await
            .is_err());
        let mut ch_host = base_source("ClickHouse", "");
        ch_host.database_host = Some("127.0.0.1".to_string());
        ch_host.database_port = Some(8443);
        ch_host.additional_options = Some(json!({ "sslEnabled": true }));
        assert_eq!(
            exec.clickhouse_http_url(&ch_host)?,
            "https://127.0.0.1:8443"
        );

        server.abort();
        Ok(())
    }

    /// It remembers nobody's login yet, and speaks no TLS.
    #[tokio::test]
    async fn a_mysql_that_has_just_started_can_be_charted() -> TestResult {
        let end = Utc::now();
        let start = end - chrono::Duration::hours(1);
        for account in [MySqlLogin::CachingSha2, MySqlLogin::Sha256] {
            let database = FreshMySql::start(MySqlLogin::CachingSha2, account, None).await?;
            let source = DataSourceRecord {
                database_host: Some("127.0.0.1".to_string()),
                database_port: Some(database.port()),
                username: Some(FreshMySql::USER.to_string()),
                password: Some(FreshMySql::PASSWORD.to_string()),
                ..base_source("MySQL", "")
            };
            let exec = permissive_executor(15_000);
            exec.test_connection(&source).await?;
            let request = query_req("SELECT 1 AS answer", "Table", start, end);
            let table = exec.query_mysql(&source, &request).await?;
            assert_eq!(table.result["rows"], json!([{ "answer": "1" }]));
            assert_eq!(database.signed_in(), 2);
        }
        Ok(())
    }

    /// A ClickHouse data source says itself whether its certificate is checked: it is, unless its
    /// option `sslRejectUnauthorized` is `false`.
    #[tokio::test]
    async fn a_clickhouse_data_source_says_whether_its_certificate_is_checked() -> TestResult {
        let certificate = Certificate::self_signed(Wanted::default()).map_err(|e| e.to_string())?;
        let context = Speaks::Tls13.server(&certificate, None);
        let answer = "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n{\"1\":1}\n";
        let server = Server::answering(context.map_err(|e| e.to_string())?, answer).await;
        let server = server.map_err(|e| e.to_string())?;
        let mut source = base_source("ClickHouse", "");
        source.database_host = Some("127.0.0.1".to_string());
        source.database_port = Some(server.port());
        for (options, is_taken) in [
            (
                json!({ "sslEnabled": true, "sslRejectUnauthorized": false }),
                true,
            ),
            (
                json!({ "sslEnabled": true, "sslRejectUnauthorized": true }),
                false,
            ),
            (json!({ "sslEnabled": true }), false),
        ] {
            source.additional_options = Some(options.clone());
            let answered = permissive_executor(10_000).test_clickhouse(&source).await;
            assert_eq!(answered.is_ok(), is_taken, "{options}: {answered:?}");
        }
        Ok(())
    }

    /// A ClickHouse login with these settings, which goes with the test.
    struct ClickHouseLogin {
        server: ClickHouseServer,
        name: String,
    }

    impl ClickHouseLogin {
        async fn create(server: &ClickHouseServer, settings: &str) -> Result<Self, TestkitError> {
            let name = unique_name("ou_test_login");
            let made = format!("CREATE USER {name} IDENTIFIED BY 'reader' SETTINGS {settings}");
            server.execute(&made).await?;
            let server = server.clone();
            Ok(Self { server, name })
        }

        fn source(&self) -> DataSourceRecord {
            DataSourceRecord {
                username: Some(self.name.clone()),
                password: Some("reader".to_string()),
                ..base_source("ClickHouse", &self.server.base_url)
            }
        }
    }

    impl Drop for ClickHouseLogin {
        fn drop(&mut self) {
            let server = self.server.clone();
            let gone = format!("DROP USER IF EXISTS {}", self.name);
            run_detached(move || async move {
                let _ = server.execute(&gone).await;
            });
        }
    }

    /// The limits of the documentation hold for each, also where ClickHouse takes none of them.
    #[tokio::test]
    async fn every_clickhouse_login_that_passes_the_test_is_charted_and_held_to_reading(
    ) -> TestResult {
        let server = or_skip!(ClickHouseServer::from_env()?);
        let end = Utc::now();
        let start = end - chrono::Duration::hours(1);
        for (settings, readonly, seconds) in [
            ("readonly = 1", 1, 0),
            ("readonly = 2", 2, 15),
            ("readonly = 2, max_execution_time = 5 MAX 10", 2, 5),
            // The next two may write.
            ("max_threads = 2", 1, 15),
            ("max_execution_time = 5 MAX 10", 1, 5),
        ] {
            let login = ClickHouseLogin::create(&server, settings).await?;
            let source = login.source();
            let exec = permissive_executor(15_000);
            let tested = exec.test_connection(&source).await;
            assert_eq!(tested, Ok(()), "{settings}");
            let read = async |sql: &str, kind: &str| {
                let request = query_req(sql, kind, start, end);
                let read = exec.query_clickhouse(&source, &request).await?;
                Ok::<_, String>(read.result)
            };

            let held = "SELECT getSetting('readonly') AS readonly,
                getSetting('max_execution_time') AS seconds";
            assert_eq!(
                read(held, "Table").await?["rows"],
                json!([{ "readonly": readonly, "seconds": seconds }]),
                "{settings}"
            );
            // 50 MB in all.
            let notes = "SELECT number, repeat('x', 1000) AS note FROM numbers(50000)";
            let table = read(notes, "Table").await?;
            let rows = table["rows"].as_array().map(<[JsValue]>::len);
            assert_eq!(rows, Some(1_000), "{settings}");
            assert_eq!(table["truncated"], json!(true), "{settings}");
            let moments = "SELECT toDateTime(1700000000 + number, 'UTC') AS time, 1 AS value
                FROM numbers(50000)";
            let chart = read(moments, "TimeSeries").await?;
            let points = chart["data"].as_array().map(<[JsValue]>::len);
            assert_eq!(points, Some(11_000), "{settings}");
            assert_eq!(chart["truncated"], json!(true), "{settings}");

            let refused = read("SELECT 1 SETTINGS readonly = 0", "Table").await.err();
            let is_told = |refused: &String| refused.contains("Cannot modify 'readonly' setting");
            assert!(
                refused.as_ref().is_some_and(is_told),
                "{settings}: {refused:?}"
            );
        }

        let login = ClickHouseLogin::create(&server, "readonly = 1").await?;
        let slow = query_req("SELECT sleep(3) AS slept", "Table", start, end);
        let given_up = permissive_executor(1_000);
        let given_up = given_up.query_clickhouse(&login.source(), &slow).await;
        assert!(given_up.is_err(), "{given_up:?}");
        Ok(())
    }

    #[tokio::test]
    async fn a_clickhouse_query_that_ends_with_a_comment_is_answered_as_without_it() -> TestResult {
        let server = or_skip!(ClickHouseServer::from_env()?);
        let source = DataSourceRecord {
            username: Some(server.username.clone()),
            password: Some(server.password.clone()),
            ..base_source("ClickHouse", &server.base_url)
        };
        let end = Utc::now();
        let exec = permissive_executor(15_000);
        for query in [
            "SELECT 1 AS value",
            "SELECT 1 AS value;",
            "SELECT 1 AS value -- by the minute",
            "SELECT 1 AS value\n-- by the minute; or by the hour",
            "SELECT 1 AS value; -- by the minute\n",
            "SELECT 1 AS value # by the minute",
            "-- by the minute\nSELECT 1 AS value /* and no more */",
        ] {
            let request = query_req(query, "Table", end, end);
            let table = exec.query_clickhouse(&source, &request).await?;
            assert_eq!(table.result["rows"], json!([{ "value": 1 }]), "{query}");
        }
        Ok(())
    }

    /// As ClickHouse 26 writes them.
    #[tokio::test]
    async fn an_answer_of_clickhouse_that_breaks_off_says_why() -> TestResult {
        let broken_off = "{\"value\":1}\n\r\n__exception__\r\noaljvrxehxolhsla\r\nCode: 159. \
            DB::Exception: Timeout exceeded: maximum: 30 seconds. (TIMEOUT_EXCEEDED)\n\
            76 oaljvrxehxolhsla\r\n__exception__\r\n";
        let app = Router::new()
            .route("/late/", post(move || async move { broken_off }))
            .route("/tsv/", post(|| async { "1\n" }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let end = Utc::now();
        let request = query_req("SELECT 1 AS value", "Table", end, end);
        let exec = permissive_executor(15_000);
        for (path, said) in [
            (
                "late",
                "ClickHouse stopped before the end of its answer: Code: 159. DB::Exception: \
                 Timeout exceeded: maximum: 30 seconds. (TIMEOUT_EXCEEDED)",
            ),
            (
                "tsv",
                "ClickHouse did not answer with rows in JSONEachRow. If the query names a \
                 FORMAT, leave it out.",
            ),
        ] {
            let source = base_source("ClickHouse", &format!("{base}/{path}"));
            let answer = exec.query_clickhouse(&source, &request).await;
            assert_eq!(answer.err().as_deref(), Some(said));
        }
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn a_postgresql_data_source_without_a_database_name_reads_postgres() -> TestResult {
        let login = or_skip!(TestPgRole::create("reader").await?);
        let url = or_skip!(service_url(PG_URL_VAR)?);
        let mut source = source_at("PostgreSQL", &url::Url::parse(&url)?);
        source.username = Some(login.name().to_string());
        source.password = Some("reader".to_string());
        let end = Utc::now();
        let request = query_req("SELECT current_database() AS name", "Table", end, end);
        let exec = permissive_executor(15_000);
        for name in [None, Some(" ".to_string())] {
            source.database_name = name;
            exec.test_connection(&source).await?;
            let table = exec.query_postgres(&source, &request).await?;
            assert_eq!(table.result["rows"], json!([{ "name": "postgres" }]));
        }
        Ok(())
    }

    /// The data source that a connection URL names.
    fn source_at(kind: &str, url: &url::Url) -> DataSourceRecord {
        DataSourceRecord {
            database_host: url.host_str().map(str::to_string),
            database_port: url.port(),
            database_name: Some(url.path().trim_start_matches('/').to_string()),
            username: Some(url.username().to_string()),
            password: url.password().map(str::to_string),
            ..base_source(kind, "")
        }
    }

    /// The documentation's query counts minutes as the database's own client does with the login.
    /// A moment is told in UTC whatever time zone the login has, and a text that looks like one as
    /// it is stored.
    #[tokio::test]
    async fn a_data_source_counts_minutes_in_the_time_zone_of_its_login() -> TestResult {
        let orders = or_skip!(CancelledOrders::create().await?);
        let source = source_at("PostgreSQL", orders.url());
        let exec = permissive_executor(15_000);
        let end = Utc::now();
        let start = end - chrono::Duration::hours(1);
        let read = async |sql: &str, kind: &str| {
            let request = query_req(sql, kind, start, end);
            let read = exec.query_postgres(&source, &request).await?;
            Ok::<_, String>(read.result)
        };
        let table = read(CancelledOrders::QUERY, "Table").await?;
        assert_eq!(table["rows"], json!([{ "cancelled": "1" }]));

        let moments = "SELECT '2026-12-25 12:00+00'::timestamptz AS time, 2 AS value,
            '2026-12-25 12:00:00.25+00'::timestamptz AS \"paid at\",
            '2026-12-25T17:30:00+05:30' AS note, '2026-12-25 17:30'::timestamp AS made";
        let paid_at = "2026-12-25T12:00:00.250Z";
        let expected = json!([{
            "time": "2026-12-25T12:00:00.000Z",
            "value": 2,
            "paid at": paid_at,
            "note": "2026-12-25T17:30:00+05:30",
            "made": "2026-12-25T17:30:00.000Z",
        }]);
        assert_eq!(read(moments, "Table").await?["rows"], expected);
        let point = read(moments, "TimeSeries").await?["data"][0].clone();
        assert_eq!(point["timestamp"], expected[0]["time"]);
        assert_eq!(point["attributes"]["paid at"], paid_at);
        Ok(())
    }

    #[test]
    fn query_line_and_column_adjusts_for_cursor_prefix_and_newlines() {
        let prefix_chars = format!("DECLARE {CURSOR} NO SCROLL CURSOR FOR ")
            .chars()
            .count();
        assert_eq!(
            query_line_and_column("SELECT nope", prefix_chars + 8, prefix_chars),
            Some((1, 8))
        );
        assert_eq!(
            query_line_and_column("SELECT 1,\n  nope", prefix_chars + 13, prefix_chars),
            Some((2, 3))
        );
        assert_eq!(query_line_and_column("SELECT 1", 1, prefix_chars), None);
        assert_eq!(
            query_line_and_column("SELECT 1", prefix_chars + 100, prefix_chars),
            None
        );
    }

    #[tokio::test]
    async fn postgresql_errors_report_query_position_without_driver_prefix_or_source_line(
    ) -> TestResult {
        let url = or_skip!(service_url(PG_URL_VAR)?);
        let source = source_at("PostgreSQL", &url::Url::parse(&url)?);
        let exec = permissive_executor(15_000);
        let end = Utc::now();

        // Missing column on line 1: PostgreSQL message + (line 1, column 8), no sqlx prefix or PG C line.
        let missing_col = exec
            .query_postgres(&source, &query_req("SELECT nope", "Table", end, end))
            .await
            .err()
            .ok_or("expected missing column error")?;
        assert_eq!(
            missing_col,
            "PostgreSQL query failed: column \"nope\" does not exist (line 1, column 8)"
        );

        // Missing column on line 2: line and column reflect the user query, not the cursor prefix.
        let multiline = exec
            .query_postgres(&source, &query_req("SELECT 1,\n  nope", "Table", end, end))
            .await
            .err()
            .ok_or("expected multiline missing column error")?;
        assert_eq!(
            multiline,
            "PostgreSQL query failed: column \"nope\" does not exist (line 2, column 3)"
        );

        // Syntax error: reports (line 1, column 8) rather than scan.l's C source line.
        let syntax = exec
            .query_postgres(&source, &query_req("SELECT {", "Table", end, end))
            .await
            .err()
            .ok_or("expected syntax error")?;
        assert_eq!(
            syntax,
            "PostgreSQL query failed: syntax error at or near \"{\" (line 1, column 8)"
        );

        // Runtime error (no PG position field): clean message alone.
        let runtime = exec
            .query_postgres(&source, &query_req("SELECT 1 / 0", "Table", end, end))
            .await
            .err()
            .ok_or("expected division by zero error")?;
        assert_eq!(runtime, "PostgreSQL query failed: division by zero");

        // Connect error (non-existent database): clean PostgreSQL message, no sqlx prefix or source line.
        let mut bad_db = source.clone();
        bad_db.database_name = Some(unique_name("ou_missing_db"));
        let connect_err = exec
            .connect_postgres(&bad_db)
            .await
            .err()
            .ok_or("expected bad database error")?;
        assert!(
            connect_err.starts_with("Could not connect to PostgreSQL data source: database \""),
            "unexpected connect error: {connect_err}"
        );
        assert!(
            !connect_err.contains("error returned from database:")
                && !connect_err.contains("at line "),
            "connect error leaked driver prefix or C source line: {connect_err}"
        );

        Ok(())
    }

    #[tokio::test]
    async fn a_real_mysql_counts_minutes_in_its_own_time_zone() -> TestResult {
        let end = Utc::now();
        let start = end - chrono::Duration::hours(1);
        for database in TestMySqlDatabase::on_each_server().await? {
            database.cancel_orders().await?;
            let source = source_at("MySQL", &url::Url::parse(database.url())?);
            let request = query_req(TestMySqlDatabase::CANCELLED_ORDERS, "Table", start, end);
            let executor = permissive_executor(15_000);
            let table = executor.query_mysql(&source, &request).await?;
            assert_eq!(table.result["rows"], json!([{ "cancelled": 1.0 }]));
        }
        Ok(())
    }

    /// The login may write.
    #[tokio::test]
    async fn a_real_mysql_is_charted_as_it_prints_its_values_and_never_written() -> TestResult {
        let end = Utc::now();
        let start = end - chrono::Duration::hours(1);
        for database in TestMySqlDatabase::on_each_server().await? {
            database
                .execute(
                    "CREATE TABLE orders (id INT, note VARCHAR(20), weight FLOAT, took TIME(3), \
                     paid DECIMAL(10, 2), made DATETIME(3), due DATE)",
                )
                .await?;
            database
                .execute(
                    "INSERT INTO orders VALUES (1, 'a;b -- c', 7.12345, '10:20:30.5', 9.9, \
                     '2026-06-15 10:20:30.25', '2026-06-15')",
                )
                .await?;
            let source = source_at("MySQL", &url::Url::parse(database.url())?);
            let exec = permissive_executor(15_000);
            let rows = async |sql: &str| {
                let request = query_req(sql, "Table", start, end);
                let table = exec.query_mysql(&source, &request).await?;
                Ok::<_, String>(table.result["rows"].clone())
            };

            let order = json!([{
                "id": 1,
                "note": "a;b -- c",
                "weight": 7.12345,
                "took": "10:20:30.500",
                "paid": "9.90",
                "made": "2026-06-15T10:20:30.250Z",
                "due": "2026-06-15T00:00:00.000Z",
            }]);
            for sql in [
                "SELECT * FROM orders WHERE note = 'a;b -- c' -- the first",
                "/* Orders; all of them */ SELECT * FROM `orders`;",
                "# Orders\nSELECT * FROM orders WHERE id = 1--0",
            ] {
                assert_eq!(rows(sql).await?, order, "{sql}");
            }
            // MySQL knows `WITH` since version 8.
            if database.number("SELECT VERSION() LIKE '5.%'").await? == 0 {
                let with = "WITH paid AS (SELECT * FROM orders) SELECT * FROM paid; -- done";
                assert_eq!(rows(with).await?, order);
            }
            for sql in [
                "SHOW TABLES",
                "DESCRIBE orders;",
                "EXPLAIN SELECT * FROM orders WHERE note = 'a;b'",
            ] {
                assert_ne!(rows(sql).await?, json!([]), "{sql}");
            }
            for sql in [
                "SELECT 1; SELECT 2",
                "SELECT 1; INSERT INTO orders (id) VALUES (2)",
                "INSERT INTO orders (id) VALUES (2)",
            ] {
                assert!(rows(sql).await.is_err(), "{sql}");
            }
            assert_eq!(database.number("SELECT COUNT(*) FROM orders").await?, 1);

            // A chart takes its time from either type, and the first number beside it.
            for (time, at) in [("made", "10:20:30.250"), ("due", "00:00:00.000")] {
                let sql = format!("SELECT note, {time} AS date, paid, id FROM orders");
                let request = query_req(&sql, "TimeSeries", start, end);
                let chart = exec.query_mysql(&source, &request).await?;
                assert_eq!(
                    chart.result,
                    json!({
                        "data": [{
                            "timestamp": format!("2026-06-15T{at}Z"),
                            "value": 9.9,
                            "attributes": { "note": "a;b -- c", "id": "1" },
                        }],
                        "truncated": false,
                    }),
                    "{time}"
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_error_of_mysql_and_sql_server_names_no_secret() -> TestResult {
        // Closed TCP port to exercise immediate connect failures & error sanitization.
        let closed_port = ou_runtime::testing::port_of_its_own()?;

        let exec = permissive_executor(150);
        let start = Utc
            .with_ymd_and_hms(2026, 12, 22, 0, 0, 0)
            .single()
            .ok_or("start")?;
        let end = Utc
            .with_ymd_and_hms(2026, 12, 22, 1, 0, 0)
            .single()
            .ok_or("end")?;

        // MySQL missing host + connect failure with credentials redacted + SSL option variants.
        let mut mysql_src = base_source("MySQL", "");
        assert!(exec.test_mysql(&mysql_src).await.is_err());
        mysql_src.database_host = Some("127.0.0.1".to_string());
        mysql_src.database_port = Some(closed_port);
        mysql_src.username = Some("mysql_user".to_string());
        mysql_src.password = Some("s3cr3t_mysql_pw".to_string());
        mysql_src.database_name = Some("mydb".to_string());
        mysql_src.additional_options =
            Some(json!({ "sslEnabled": true, "sslRejectUnauthorized": false }));
        let err = exec
            .test_connection(&mysql_src)
            .await
            .err()
            .ok_or("expected mysql err")?;
        assert!(!err.contains("s3cr3t_mysql_pw"));
        let _ = build_mysql_connect_options(
            "db.example.test",
            3306,
            Some("app"),
            Some("u"),
            Some("p"),
            true,
            true,
        );
        let _ =
            build_mysql_connect_options("db.example.test", 3306, None, None, None, false, false);

        // MSSQL missing host + SSL enabled/disabled + connect error sanitization.
        let mut mssql_src = base_source("Microsoft SQL Server", "");
        assert!(exec.test_sql_server(&mssql_src).await.is_err());
        mssql_src.database_host = Some("127.0.0.1".to_string());
        mssql_src.database_port = Some(closed_port);
        mssql_src.database_name = Some("master".to_string());
        mssql_src.username = Some("sa".to_string());
        mssql_src.password = Some("s3cr3t_mssql_pw".to_string());
        mssql_src.additional_options =
            Some(json!({ "sslEnabled": true, "sslRejectUnauthorized": false }));
        let err = exec
            .query_sql_server(&mssql_src, &query_req("SELECT 1", "Table", start, end))
            .await
            .err()
            .ok_or("expected mssql err")?;
        assert!(!err.contains("s3cr3t_mssql_pw"));

        // R5-DATA-002: reject query/fragment smuggling on HTTP/ClickHouse URLs and bare DB hosts.
        let ch_smuggle = base_source("ClickHouse", "https://ch.example.com:8443/?readonly=0#");
        assert!(
            exec.test_connection(&ch_smuggle).await.is_err(),
            "ClickHouse URL with query/fragment must be rejected"
        );
        let es_smuggle = base_source(
            "Elasticsearch",
            "https://es.example.com:9200/_delete_by_query#",
        );
        assert!(
            exec.test_connection(&es_smuggle).await.is_err(),
            "Elasticsearch URL with fragment must be rejected"
        );
        let mut bad_pg = base_source("PostgreSQL", "");
        bad_pg.database_host = Some("db.example.com/?sslmode=disable#".to_string());
        assert!(
            exec.test_connection(&bad_pg).await.is_err(),
            "databaseHost containing URL path/query/fragment delimiters must be rejected"
        );

        Ok(())
    }
}
