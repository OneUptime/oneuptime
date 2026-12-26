//! Live SQL, ClickHouse, MongoDB, and Snowflake query runners on `LiveDataSourceExecutor`.

use super::instants;
use super::rows_read::RowsRead;
use super::sql_safety_and_net::*;
use super::*;
use crate::state::{DataSourceQueryRequest, DataSourceQueryResult, DataSourceRecord};
use axum::http::{HeaderName, HeaderValue, Method};
use bytes::Bytes;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use futures::TryStreamExt as _;
use ou_database_agent::session::{connect_mysql, one_mysql_statement};
use ou_database_agent::statements::SqlReadOnlyDialect;
use ou_http_kit::client::{HttpClientError, PinnedRequest, RetryConfig};
use ou_http_kit::{
    behind_a_port, connect_to_one_of, AnswerSize, CertificateCheck, CountedAnswers, TlsOptions,
};
use serde_json::{Map, Value};
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection, MySqlRow, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgConnection, PgRow};
use sqlx::{Column as _, Connection as _, Executor as _, Row, TypeInfo as _};
use std::borrow::Cow;
use std::net::SocketAddr;
use std::time::Duration;
use tiberius::{
    AuthMethod, Client, ColumnData, Config as TdsConfig, EncryptionLevel, FromSql as _,
    Row as TdsRow,
};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

// ============================================================================
// External Connectors: Prometheus, Loki, Elasticsearch, REST API, ClickHouse, Postgres
// ============================================================================

/// A connection to a project's Microsoft SQL Server.
type SqlServerClient = Client<Compat<CountedAnswers<TcpStream>>>;

pub(super) struct PinnedHttpRequest<'a> {
    pub(super) method: Method,
    pub(super) url: &'a str,
    pub(super) extra_headers: &'a [(&'a str, &'a str)],
    pub(super) body: Option<Bytes>,
    pub(super) timeout: Duration,
    pub(super) include_default_auth: bool,
    pub(super) certificate_check: CertificateCheck,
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
        let resp = tokio::time::timeout(timeout, request.send(&self.ssrf_policy, &retry))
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

    pub(super) async fn test_loki(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Loki")?;
        let url = build_url_with_query(&base, "/loki/api/v1/labels", &[]);
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(status, &body, "Loki")?;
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

    pub(super) async fn test_elasticsearch(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "Elasticsearch")?;
        let url = format!("{}/", base.trim_end_matches('/'));
        let (status, body) = self
            .send_pinned(source, Method::GET, &url, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(status, &body, "Elasticsearch")?;
        Ok(())
    }

    pub(super) async fn query_elasticsearch(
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

    pub(super) async fn test_rest_api(&self, source: &DataSourceRecord) -> Result<(), String> {
        let base = required_http_url(source, "REST API")?;
        let (status, body) = self
            .send_pinned(source, Method::GET, &base, &[], None, self.connect_timeout)
            .await?;
        ensure_http_ok(status, &body, "REST API")?;
        Ok(())
    }

    pub(super) async fn query_rest_api(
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

    pub(super) fn clickhouse_http_url(&self, source: &DataSourceRecord) -> Result<String, String> {
        let trimmed = source.endpoint.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Ok(trimmed.trim_end_matches('/').to_string());
        }
        let (host, port) = database_host_port(source, 8123)?;
        let ssl = option_bool(source.additional_options.as_ref(), "sslEnabled").unwrap_or(false);
        let scheme = if ssl { "https" } else { "http" };
        Ok(format!("{scheme}://{host}:{port}"))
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

    pub(super) async fn test_clickhouse(&self, source: &DataSourceRecord) -> Result<(), String> {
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
                PinnedHttpRequest {
                    method: Method::POST,
                    url: &url,
                    extra_headers: &header_refs,
                    body: Some(Bytes::from_static(b"SELECT 1")),
                    timeout: self.connect_timeout,
                    include_default_auth: false,
                    certificate_check: Self::clickhouse_certificate_check(source),
                },
            )
            .await?;
        ensure_http_ok(status, &body, "ClickHouse")?;
        Ok(())
    }

    pub(super) async fn query_clickhouse(
        &self,
        source: &DataSourceRecord,
        req: &DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let sql = apply_sql_time_macros(req.query, req.start_date, req.end_date);
        validate_read_only_sql_for_dialect(&sql, SqlReadOnlyDialect::ClickHouse)?;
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
                PinnedHttpRequest {
                    method: Method::POST,
                    url: &url,
                    extra_headers: &header_refs,
                    body: Some(Bytes::from(query_body)),
                    timeout: self.query_timeout,
                    include_default_auth: false,
                    certificate_check: Self::clickhouse_certificate_check(source),
                },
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

    pub(super) async fn connect_postgres(
        &self,
        source: &DataSourceRecord,
    ) -> Result<PgConnection, String> {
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
            .statement_cache_capacity(0)
            .options([
                ("default_transaction_read_only", "on"),
                ("statement_timeout", "30000"),
            ]);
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
        let connecting = ou_postgres_relay::connect_at(&opts, &ips);
        tokio::time::timeout(self.connect_timeout, connecting)
            .await
            .map_err(|_| "Connection to PostgreSQL timed out.".to_string())?
            .map_err(|err| {
                format!(
                    "Could not connect to PostgreSQL data source: {}",
                    sanitize_sql_error(&err.to_string(), source)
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
                sanitize_sql_error(&err.to_string(), source)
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
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let max_rows = if is_table {
            self.max_table_rows
        } else {
            self.max_time_series_rows
        };

        let mut conn = self.connect_postgres(source).await?;
        // `SHOW` and `EXPLAIN` cannot be wrapped in `FROM (...)`: they run as they are on the
        // read-only connection, and each column of a row is decoded into JSON.
        let can_wrap = matches!(head.as_str(), "SELECT" | "WITH");
        let statement = if can_wrap {
            Cow::Owned(format!(
                "SELECT row_to_json(ou_q) AS row_json FROM ({sql_clean}) AS ou_q LIMIT {}",
                max_rows + 1
            ))
        } else {
            Cow::Borrowed(sql_clean)
        };
        let mut rows = RowsRead::up_to(max_rows + 1);
        let read = async {
            let query = sqlx::query(sqlx::AssertSqlSafe(&*statement)).persistent(false);
            let mut stream = conn.fetch(query);
            while let Some(row) = stream.try_next().await? {
                let row: Value = if can_wrap {
                    row.try_get("row_json")?
                } else {
                    pg_row_to_json(&row)
                };
                if !rows.keep(row) {
                    break;
                }
            }
            drop(stream);
            if can_wrap {
                instants::in_utc(rows.kept(), sql_clean, &mut conn).await;
            }
            Ok::<_, sqlx::Error>(())
        };
        let res = tokio::time::timeout(self.query_timeout, read).await;
        let _ = tokio::time::timeout(SQL_TEARDOWN_TIMEOUT, conn.close()).await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                return Err(format!(
                    "PostgreSQL query failed: {}",
                    sanitize_sql_error(&err.to_string(), source)
                ))
            }
            Err(_) => return Err("PostgreSQL query timed out.".to_string()),
        }
        let rows = rows.into_rows()?;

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
        let is_table = req.result_kind.eq_ignore_ascii_case("Table");
        let max_rows = if is_table {
            self.max_table_rows
        } else {
            self.max_time_series_rows
        };
        let fetch_limit = max_rows + 1;

        let (mut conn, size) = self.connect_mysql(source).await?;
        let timeout_ms = self.query_timeout.as_millis();

        let query_res: Result<(RowsRead, bool), String> = async {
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
                let mut rows = RowsRead::up_to(fetch_limit);
                while let Some(row) = stream.try_next().await? {
                    size.row_is_read();
                    if !rows.keep(mysql_row_to_json(&row)) {
                        return Ok::<_, sqlx::Error>((rows, true));
                    }
                }
                Ok((rows, false))
            };
            match tokio::time::timeout(self.query_timeout, read_fut).await {
                Ok(Ok(pair)) => Ok(pair),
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
        let rows = rows.into_rows()?;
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
        let ips = resolve_and_validate_host(host, port, &self.ssrf_policy).await?;
        let with_port = |ip| SocketAddr::new(ip, port);
        let addresses: Vec<SocketAddr> = ips.into_iter().map(with_port).collect();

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

        let size = AnswerSize::of_a_row();
        let open_fut = async {
            let tcp = connect_to_one_of(&addresses)
                .await
                .map_err(|err| format!("Could not reach Microsoft SQL Server: {err}"))?;
            let _ = tcp.set_nodelay(true);
            Client::connect(tds, CountedAnswers::new(tcp, size.clone()).compat_write())
                .await
                .map_err(|err| format!("Could not connect to Microsoft SQL Server: {err}"))
        };

        let client = tokio::time::timeout(self.connect_timeout, open_fut)
            .await
            .map_err(|_| "Connection to Microsoft SQL Server timed out.".to_string())?
            .map_err(|msg| sanitize_sql_error(&msg, source))?;
        Ok((client, size))
    }

    pub(super) async fn execute_sql_server_readonly(
        &self,
        source: &DataSourceRecord,
        sql: &str,
        row_fetch_limit: usize,
    ) -> Result<Vec<Value>, String> {
        let (mut client, size) = self.connect_sql_server(source).await?;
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
                let mut stream = client.simple_query(sql).await?.into_row_stream();
                let mut rows = RowsRead::up_to(row_fetch_limit);
                while let Some(row) = stream.try_next().await? {
                    size.row_is_read();
                    // The rows of the first result. What comes after it is only read to its end.
                    if row.result_index() == 0 && !rows.keep(mssql_row_to_json(&row)) {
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
            .execute_sql_server_readonly(source, "SELECT 1", 1)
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

pub(super) fn pg_row_to_json(row: &PgRow) -> Value {
    let mut obj = Map::new();
    for (idx, col) in row.columns().iter().enumerate() {
        let val = match col.type_info().name() {
            "BOOL" => row
                .try_get::<Option<bool>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, Value::Bool),
            "INT2" => row
                .try_get::<Option<i16>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, Value::from),
            "INT4" => row
                .try_get::<Option<i32>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, Value::from),
            "INT8" => row
                .try_get::<Option<i64>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, Value::from),
            "FLOAT4" => row
                .try_get::<Option<f32>, _>(idx)
                .ok()
                .flatten()
                .and_then(|v| serde_json::Number::from_f64(f64::from(v)))
                .map_or(Value::Null, Value::Number),
            "FLOAT8" => row
                .try_get::<Option<f64>, _>(idx)
                .ok()
                .flatten()
                .and_then(serde_json::Number::from_f64)
                .map_or(Value::Null, Value::Number),
            "JSON" | "JSONB" => row
                .try_get::<Option<Value>, _>(idx)
                .ok()
                .flatten()
                .unwrap_or(Value::Null),
            "UUID" => row
                .try_get::<Option<uuid::Uuid>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, |u| Value::String(u.to_string())),
            "TIMESTAMPTZ" => row
                .try_get::<Option<DateTime<Utc>>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, |dt| Value::String(dt.to_rfc3339())),
            "TIMESTAMP" => row
                .try_get::<Option<NaiveDateTime>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, |dt| Value::String(dt.and_utc().to_rfc3339())),
            "DATE" => row
                .try_get::<Option<NaiveDate>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, |d| Value::String(d.to_string())),
            _ => row
                .try_get::<Option<String>, _>(idx)
                .ok()
                .flatten()
                .map_or(Value::Null, Value::String),
        };
        obj.insert(col.name().to_string(), val);
    }
    Value::Object(obj)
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

pub(super) fn mysql_row_to_json(row: &MySqlRow) -> Value {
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

pub(super) fn mysql_cell_to_json(type_name: &str, bytes: Option<&[u8]>) -> Value {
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

pub(super) fn mssql_row_to_json(row: &TdsRow) -> Value {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::DataSourceExecutor as _;
    use axum::routing::{any, get, post};
    use axum::Router;
    use chrono::TimeZone as _;
    use ou_http_kit::SsrfPolicy;
    use ou_testkit::{or_skip, CancelledOrders, FreshMySql, MySqlLogin, TestMySqlDatabase};
    use ou_tls::testing::{Certificate, Server, Speaks, Wanted};
    use serde_json::json;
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

    #[tokio::test]
    async fn http_connectors_cover_non_json_rest_paths_timeout_and_headers() -> TestResult {
        let app = Router::new()
            .route("/bad-json/api/v1/query", get(|| async { "not-json" }))
            .route("/bad-json/api/v1/query_range", get(|| async { "not-json" }))
            .route(
                "/bad-json/loki/api/v1/query_range",
                get(|| async { "not-json" }),
            )
            .route("/bad-json/_search", post(|| async { "not-json" }))
            .route(
                "/rest/items",
                get(|| async { r#"[{"t":1700000000,"v":1.5}]"# }),
            )
            .route("/rest/bad", get(|| async { "plain-text" }))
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

        // Non-JSON responses from Prometheus, Loki, Elasticsearch.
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

        // Elasticsearch default "/_search" path (no elasticsearchIndex option) + non-JSON.
        let es = base_source("Elasticsearch", &format!("{base}/bad-json"));
        assert!(exec
            .query_elasticsearch(&es, &query_req("{}", "Table", start, end))
            .await
            .is_err());

        // REST API: invalid JSON, non-object JSON, relative path without leading '/',
        // rowsPath = None resolving directly to root JSON array, non-JSON, string POST body,
        // and non-array rowsPath error.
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
                &query_req(r#"{"path":"items","method":"GET"}"#, "Table", start, end),
            )
            .await?;
        assert_eq!(rest_ok.result_kind, "Table");
        assert!(exec
            .query_rest_api(
                &rest_root,
                &query_req(r#"{"path":"bad","method":"GET"}"#, "Table", start, end),
            )
            .await
            .is_err());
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
        let answer = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n1\n";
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
        assert_eq!(table["rows"], json!([{ "cancelled": 1 }]));

        let moments = "SELECT '2026-12-25 12:00+00'::timestamptz AS time, 2 AS value,
            '2026-12-25 12:00:00.25+00'::timestamptz AS \"paid at\",
            '2026-12-25T17:30:00+05:30' AS note, '2026-12-25 17:30'::timestamp AS made";
        let paid_at = "2026-12-25T12:00:00.250+00:00";
        let expected = json!([{
            "time": "2026-12-25T12:00:00+00:00",
            "value": 2,
            "paid at": paid_at,
            "note": "2026-12-25T17:30:00+05:30",
            "made": "2026-12-25T17:30:00",
        }]);
        assert_eq!(read(moments, "Table").await?["rows"], expected);
        let point = read(moments, "TimeSeries").await?["data"][0].clone();
        assert_eq!(point["timestamp"], expected[0]["time"]);
        assert_eq!(point["attributes"]["paid at"], paid_at);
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
                "id": 1.0,
                "note": "a;b -- c",
                "weight": 7.12345,
                "took": "10:20:30.500",
                "paid": "9.90",
                "made": "2026-06-15T10:20:30.250+00:00",
                "due": "2026-06-15T00:00:00+00:00",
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
        }
        Ok(())
    }

    #[tokio::test]
    async fn mysql_mssql_cell_decoders_and_error_paths_are_covered() -> TestResult {
        // Closed TCP port to exercise immediate connect failures & error sanitization.
        let closed = TcpListener::bind("127.0.0.1:0").await?;
        let closed_port = closed.local_addr()?.port();
        drop(closed);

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

        // mysql_cell_to_json across all type families.
        assert_eq!(mysql_cell_to_json("INT", None), Value::Null);
        assert_eq!(mysql_cell_to_json("INT", Some(b"42")), json!(42.0));
        assert_eq!(mysql_cell_to_json("DOUBLE", Some(b"3.5")), json!(3.5));
        assert_eq!(mysql_cell_to_json("INT", Some(b"nan")), Value::Null);
        assert_eq!(
            mysql_cell_to_json("DATE", Some(b"2026-12-22")),
            json!("2026-12-22T00:00:00+00:00")
        );
        assert_eq!(
            mysql_cell_to_json("DATE", Some(b"not-date")),
            json!("not-date")
        );
        assert!(mysql_cell_to_json("DATETIME", Some(b"2026-12-22 10:20:30"))
            .as_str()
            .is_some_and(|s| s.starts_with("2026-12-22T10:20:30")));
        assert_eq!(
            mysql_cell_to_json("TIMESTAMP", Some(b"bad-ts")),
            json!("bad-ts")
        );
        assert_eq!(
            mysql_cell_to_json("JSON", Some(b"{\"a\":1}")),
            json!({"a": 1})
        );
        assert_eq!(mysql_cell_to_json("JSON", Some(b"{bad")), Value::Null);
        assert_eq!(
            mysql_cell_to_json("BLOB", Some(b"\x01\x02")),
            json!("[binary]")
        );
        assert_eq!(
            mysql_cell_to_json("VARCHAR", Some(b"hello")),
            json!("hello")
        );

        // mssql_cell_to_json across ColumnData variants.
        assert_eq!(mssql_cell_to_json(&ColumnData::U8(Some(7))), json!(7));
        assert_eq!(mssql_cell_to_json(&ColumnData::U8(None)), Value::Null);
        assert_eq!(mssql_cell_to_json(&ColumnData::I16(Some(-3))), json!(-3));
        assert_eq!(mssql_cell_to_json(&ColumnData::I32(Some(99))), json!(99));
        assert_eq!(
            mssql_cell_to_json(&ColumnData::I64(Some(1000))),
            json!(1000)
        );
        assert_eq!(mssql_cell_to_json(&ColumnData::F32(Some(1.5))), json!(1.5));
        assert_eq!(
            mssql_cell_to_json(&ColumnData::F64(Some(2.25))),
            json!(2.25)
        );
        assert_eq!(
            mssql_cell_to_json(&ColumnData::Bit(Some(true))),
            json!(true)
        );
        assert_eq!(
            mssql_cell_to_json(&ColumnData::String(Some("hi".into()))),
            json!("hi")
        );
        assert_eq!(
            mssql_cell_to_json(&ColumnData::Binary(Some(vec![1u8].into()))),
            json!("[binary]")
        );
        assert_eq!(
            mssql_cell_to_json(&ColumnData::Guid(Some(uuid::Uuid::nil()))),
            json!("00000000-0000-0000-0000-000000000000")
        );
        assert_eq!(mssql_cell_to_json(&ColumnData::Date(None)), Value::Null);
        assert_eq!(mssql_cell_to_json(&ColumnData::Time(None)), Value::Null);
        assert_eq!(mssql_cell_to_json(&ColumnData::DateTime(None)), Value::Null);
        assert_eq!(
            mssql_cell_to_json(&ColumnData::DateTimeOffset(None)),
            Value::Null
        );

        // Live Postgres row decoding (if OU_TEST_PG_URL is available) covering SHOW + pg_row_to_json.
        if let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") {
            let pool = sqlx::PgPool::connect(&pg_url).await?;
            let row = sqlx::query(
                "SELECT true AS b, 1::int2 AS i2, 2::int4 AS i4, 3::int8 AS i8, \
                 1.5::float4 AS f4, 2.5::float8 AS f8, '{\"k\":1}'::jsonb AS jb, \
                 '00000000-0000-0000-0000-000000000000'::uuid AS u, \
                 now() AS tz, '2026-12-22 10:00:00'::timestamp AS ts, \
                 '2026-12-22'::date AS d, 'abc'::text AS t",
            )
            .fetch_one(&pool)
            .await?;
            let decoded = pg_row_to_json(&row);
            assert_eq!(decoded["b"], json!(true));
            assert_eq!(decoded["i2"], json!(1));
            assert_eq!(decoded["i4"], json!(2));
            assert_eq!(decoded["i8"], json!(3));
            assert_eq!(decoded["jb"], json!({"k": 1}));
            assert_eq!(decoded["t"], json!("abc"));
            pool.close().await;
        }

        Ok(())
    }
}
