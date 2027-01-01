#![allow(dead_code)]

mod result_names;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::scope::{extract_api_key_from_headers, CallerContext, ScopeError};
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_db_ch::{gzip_decompress_bounded, ClickHouseClient, ClickHouseConfig};
use ou_wire::{HEADER_MULTI_TENANT, HEADER_TENANT_ID};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tower::ServiceExt;

pub use result_names::results_read_as_columns;

pub type MockResponder = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;

pub struct MockClickHouse {
    pub url: String,
    pub requests: Arc<Mutex<Vec<String>>>,
    responder: Arc<Mutex<MockResponder>>,
    handle: JoinHandle<()>,
}

impl MockClickHouse {
    pub async fn start(
        handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let responder: Arc<Mutex<MockResponder>> = Arc::new(Mutex::new(Arc::new(handler)));

        let reqs_clone = Arc::clone(&requests);
        let resp_clone = Arc::clone(&responder);
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let reqs_c = Arc::clone(&reqs_clone);
                let resp_c = Arc::clone(&resp_clone);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 8192];
                    let mut content_len: Option<usize> = None;
                    let mut header_end: Option<usize> = None;
                    loop {
                        let Ok(n) = sock.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let hdrs = String::from_utf8_lossy(&buf[..pos]);
                                for line in hdrs.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().ok();
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(hend) = header_end {
                            let expected = content_len.unwrap_or(0);
                            if buf.len() >= hend + expected {
                                break;
                            }
                        }
                    }
                    let raw = String::from_utf8_lossy(&buf).into_owned();
                    reqs_c.lock().push(raw.clone());
                    let cb = Arc::clone(&resp_c.lock());
                    let shadowed = results_read_as_columns(&inlined_statement(&raw));
                    let (status, body) = if shadowed.is_empty() {
                        cb(&raw)
                    } else {
                        // The server would answer, with other rows than the statement means.
                        (
                            500,
                            format!("WHERE reads the results {shadowed:?}, not the columns"),
                        )
                    };
                    let status_text = match status {
                        200 => "200 OK",
                        400 => "400 Bad Request",
                        504 => "504 Gateway Timeout",
                        _ => "500 Internal Server Error",
                    };
                    let reply = format!(
                        "HTTP/1.1 {status_text}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(reply.as_bytes()).await;
                });
            }
        });

        Ok(Self {
            url: format!("http://{addr}"),
            requests,
            responder,
            handle,
        })
    }

    pub fn set_responder(&self, handler: impl Fn(&str) -> (u16, String) + Send + Sync + 'static) {
        *self.responder.lock() = Arc::new(handler);
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().len()
    }

    pub fn last_request(&self) -> Option<String> {
        self.requests.lock().last().cloned()
    }

    pub fn state(&self) -> Result<Arc<AnalyticsApiState>, Box<dyn std::error::Error>> {
        let client = ClickHouseClient::new(ClickHouseConfig::new(self.url.clone()))?;
        Ok(Arc::new(AnalyticsApiState::new(
            client,
            Arc::new(HeaderCallers),
        )))
    }

    pub fn router(&self) -> Result<Router, Box<dyn std::error::Error>> {
        Ok(analytics_router(self.state()?))
    }
}

impl Drop for MockClickHouse {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

pub const TEST_TENANT_ID: &str = "11111111-1111-1111-1111-111111111111";

/// The service every [`telemetry_row`] is of.
pub const TEST_SERVICE_ID: &str = "33333333-3333-4000-8000-000000000001";

/// A row of telemetry of the test project at `at`, with `more` of its table's columns, as ingest
/// writes one.
pub fn telemetry_row(at: DateTime<Utc>, more: Value) -> Value {
    let mut row = json!({
        "_id": format!("{}-{more}", at.timestamp_millis()),
        "projectId": TEST_TENANT_ID,
        "primaryEntityId": TEST_SERVICE_ID,
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": at.timestamp_nanos_opt(),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    row
}

/// The most rows ClickHouse read for one statement that begins with `start`, as its own log says.
pub async fn most_rows_read(
    clickhouse: &ClickHouseClient,
    start: &str,
) -> Result<u64, Box<dyn std::error::Error>> {
    clickhouse.execute("SYSTEM FLUSH LOGS query_log").await?;
    let rows = clickhouse
        .execute(&format!(
            "SELECT max(read_rows) FROM system.query_log WHERE event_date >= yesterday() \
             AND current_database = '{}' AND type = 'QueryFinish' AND is_initial_query \
             AND startsWith(query, '{start}')",
            clickhouse.database()
        ))
        .await?;
    Ok(rows.trim().parse()?)
}

/// The table whose records are asked for at `path`.
pub fn table_at(path: &str) -> Option<&'static ou_schema_ir::ChTableDescriptor> {
    ou_schema_ir::ch_tables()
        .iter()
        .find(|table| table.crud_api_path == Some(path))
}

/// The smallest row that a create at `path` takes, with `more` of its table's columns.
pub fn smallest_row(path: &str, more: Value) -> Value {
    let by_server = ["projectId", "_id", "createdAt", "retentionDate"];
    let columns = table_at(path)
        .map(|table| table.columns())
        .unwrap_or_default();
    let mut row: Map<String, Value> = columns
        .iter()
        .filter(|column| column.required && !by_server.contains(&column.key))
        .filter(|column| column.documented_default.is_none() && column.default_expression.is_none())
        .map(|column| {
            let value = match column.column_type {
                "Object ID" => json!(TEST_SERVICE_ID),
                "Text" => json!("text"),
                "Date" | "DateTime64" => {
                    json!(Utc::now().format("%Y-%m-%d %H:%M:%S").to_string())
                }
                _ => json!(1),
            };
            (column.key.to_string(), value)
        })
        .collect();
    row.extend(more.as_object().cloned().unwrap_or_default());
    Value::Object(row)
}

/// What `router` answers the project's owner: an answer as text, a pprof file as what it holds.
pub async fn read_answer(
    router: &Router,
    (method, path, body): (Method, &str, &Value),
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let mut request = Request::builder().method(method).uri(path);
    for (key, value) in owner_headers() {
        request = request.header(key, value);
    }
    let request = request
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let bytes = match path.ends_with("/pprof") && status.is_success() {
        true => gzip_decompress_bounded(&bytes, 1024 * 1024)?,
        false => bytes.to_vec(),
    };
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

pub async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = if let Some(val) = body {
        builder
            .header("content-type", "application/json")
            .body(Body::from(val.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

pub async fn send_json_with_headers(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, axum::http::HeaderMap, String), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = match body {
        Some(val) => builder
            .header("content-type", "application/json")
            .body(Body::from(val.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let response_headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((
        status,
        response_headers,
        String::from_utf8_lossy(&bytes).into_owned(),
    ))
}

pub async fn send_raw(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = builder.body(Body::from(body.to_string()))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
}

pub fn owner_headers() -> [(&'static str, &'static str); 3] {
    [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-permissions", "ProjectOwner"),
    ]
}

/// A server admin (a master admin) working in the test project: reads every
/// audit log entry as it was recorded, as Node's do.
pub fn server_admin_headers() -> [(&'static str, &'static str); 3] {
    [
        ("tenantid", TEST_TENANT_ID),
        ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
        ("x-ou-is-master-admin", "true"),
    ]
}

/// ClickHouse's answer to a query it stopped at its `max_execution_time`, as
/// the server sends it: ou-db-ch tells a timeout by its code and type, as Node does.
pub const TIMED_OUT: &str = "Code: 159. DB::Exception: Timeout exceeded: elapsed 1000.206 ms, maximum: 1000 ms. (TIMEOUT_EXCEEDED) (version 26.7.38.18 (official build))";

/// `text` as a query string holds it.
pub fn url_encoded(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02X}")).collect()
}

pub fn ndjson(rows: &[Value]) -> String {
    let mut s = String::new();
    for r in rows {
        s.push_str(&r.to_string());
        s.push('\n');
    }
    s
}

/// ClickHouse's answer to the two statements that read a window of profiles, for one with a sample
/// of `value` in one stack of `frames`, or with none; nothing for any other statement.
pub fn profile_window(statement: &str, frames: &[&str], value: u64) -> Option<(u16, String)> {
    let samples = u64::from(!frames.is_empty());
    let stack = json!({
        "stacktrace": frames, "frameTypes": vec!["native"; frames.len()],
        "totalValue": value, "sampleCount": samples,
    });
    let totals = json!({
        "windowTotal": value, "windowSamples": samples,
        "functionTotal": value, "functionSelf": 0, "functionSamples": samples,
    });
    let rows = if statement.contains("AS windowSamples") {
        vec![totals]
    } else if statement.contains("AS heaviest") {
        vec![stack; usize::from(!frames.is_empty())]
    } else {
        return None;
    };
    Some((200, ndjson(&rows)))
}

/// Tells callers apart by the `x-ou-*` headers a test sends ([`parse_caller_headers`]).
pub struct HeaderCallers;

#[async_trait]
impl CallerResolver for HeaderCallers {
    async fn resolve_caller(
        &self,
        request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        Ok(parse_caller_headers(&request.headers)?)
    }
}

/// The suites' stand-in for a session: the caller the request's headers claim
/// (`tenantid`, `apikey`, `is-multi-tenant-query`, optional
/// `x-ou-permissions`, `x-ou-user-id`, `x-ou-readable-ids`, `x-ou-writable-ids`,
/// `x-ou-blocked-ids`, `x-ou-llm-restricted-ids`, `x-ou-is-root`, `x-ou-is-master-admin`,
/// `x-ou-read-only`, `x-ou-projects`, `x-ou-denied-columns`). Only tests trust them.
pub fn parse_caller_headers(headers: &HeaderMap) -> Result<CallerContext, ScopeError> {
    let tenant_id = headers
        .get(HEADER_TENANT_ID)
        .or_else(|| headers.get("projectid"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let multi_raw = headers
        .get(HEADER_MULTI_TENANT)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    let is_multi_tenant_query = multi_raw.eq_ignore_ascii_case("true") || multi_raw == "1";

    if tenant_id.is_some() && is_multi_tenant_query {
        return Err(ScopeError::BadData(
            "Cannot send both 'tenantid' and 'is-multi-tenant-query' headers in the same request."
                .to_string(),
        ));
    }

    let api_key = extract_api_key_from_headers(headers);
    let user_id = header_str(headers, "x-ou-user-id").map(ToString::to_string);
    let is_root = header_bool(headers, "x-ou-is-root");
    let is_master_admin = header_bool(headers, "x-ou-is-master-admin");
    let read_only = header_bool(headers, "x-ou-read-only");

    let permissions: BTreeSet<String> = parse_csv_header(headers, "x-ou-permissions")
        .unwrap_or_default()
        .into_iter()
        .collect();
    let blocked_permissions: BTreeSet<String> =
        parse_csv_header(headers, "x-ou-blocked-permissions")
            .unwrap_or_default()
            .into_iter()
            .collect();
    let allowed_project_ids = parse_csv_header(headers, "x-ou-projects").unwrap_or_default();
    let readable_resource_ids = if headers.contains_key("x-ou-readable-ids") {
        Some(parse_csv_header(headers, "x-ou-readable-ids").unwrap_or_default())
    } else {
        None
    };
    let writable_resource_ids = if headers.contains_key("x-ou-writable-ids") {
        Some(parse_csv_header(headers, "x-ou-writable-ids").unwrap_or_default())
    } else {
        None
    };
    let blocked_resource_ids = parse_csv_header(headers, "x-ou-blocked-ids").unwrap_or_default();
    let llm_restricted_service_ids =
        parse_csv_header(headers, "x-ou-llm-restricted-ids").unwrap_or_default();
    let denied_columns: BTreeSet<String> = parse_csv_header(headers, "x-ou-denied-columns")
        .unwrap_or_default()
        .into_iter()
        .collect();

    Ok(CallerContext {
        tenant_id,
        api_key,
        is_multi_tenant_query,
        user_id,
        is_root,
        is_master_admin,
        can_write: !read_only,
        permissions,
        blocked_permissions,
        allowed_project_ids,
        readable_resource_ids,
        writable_resource_ids,
        blocked_resource_ids,
        llm_restricted_service_ids,
        denied_columns,
        ..CallerContext::default()
    })
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn header_bool(headers: &HeaderMap, name: &str) -> bool {
    header_str(headers, name).is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1")
}

fn parse_csv_header(headers: &HeaderMap, name: &str) -> Option<Vec<String>> {
    let raw = headers.get(name)?.to_str().ok()?;
    let items: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    Some(items)
}

/// The statement a request sent to ClickHouse as it reads with its values in
/// place: each `{pN:Type}` placeholder replaced by the request's `param_pN`,
/// a text value in quotes. A test can then read which column a statement
/// compares, and with what.
pub fn inlined_statement(raw: &str) -> String {
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw, ""));
    let query = head
        .lines()
        .next()
        .and_then(|request_line| request_line.split_whitespace().nth(1))
        .and_then(|target| target.split_once('?'))
        .map_or("", |(_, query)| query);
    let params: std::collections::BTreeMap<&str, String> = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter_map(|(key, value)| Some((key.strip_prefix("param_")?, percent_decoded(value))))
        .collect();

    let mut statement = String::new();
    let mut rest = body;
    while let Some(open) = rest.find('{') {
        statement.push_str(rest.get(..open).unwrap_or_default());
        let tail = rest.get(open..).unwrap_or_default();
        let placeholder = tail.find('}').and_then(|close| {
            let (name, kind) = tail.get(1..close)?.split_once(':')?;
            Some((close, params.get(name)?, kind))
        });
        match placeholder {
            Some((close, value, kind)) => {
                if kind.starts_with("String") {
                    statement.push_str(&format!("'{value}'"));
                } else {
                    statement.push_str(value);
                }
                rest = tail.get(close + 1..).unwrap_or_default();
            }
            None => {
                statement.push('{');
                rest = tail.get(1..).unwrap_or_default();
            }
        }
    }
    statement.push_str(rest);
    statement
}

/// A query-string value as it was before it was percent-encoded.
fn percent_decoded(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut at = 0;
    while let Some(&byte) = text.as_bytes().get(at) {
        let escaped = (byte == b'%')
            .then(|| text.get(at + 1..at + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (escaped, byte) {
            (Some(decoded), _) => {
                bytes.push(decoded);
                at += 3;
            }
            (None, b'+') => {
                bytes.push(b' ');
                at += 1;
            }
            (None, other) => {
                bytes.push(other);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
