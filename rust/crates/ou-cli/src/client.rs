//! HTTP API client with strict same-server redirect enforcement matching
//! `packages/CLI/Core/ApiClient.ts` (`#13728`).

use crate::error::CliError;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use reqwest::redirect::Policy;
use serde_json::{json, Value};
use std::time::Duration;
use url::Url;

/// Response returned by an API call along with selected metadata headers.
#[derive(Debug, Clone, PartialEq)]
pub struct ApiResponse {
    /// Parsed JSON body (or string value for text/csv responses).
    pub body: Value,
    /// HTTP status code.
    pub status: u16,
    /// Optional `X-OneUptime-Fields-Left-Out` server header.
    pub fields_left_out: Option<String>,
    /// Optional `Retry-After` header (raw string).
    pub retry_after: Option<String>,
    /// Optional `Date` response header (for server clock in `logs --follow`).
    pub server_date: Option<String>,
}

/// Outcome of `GET /api/admin/health/doctor?live=true`.
#[derive(Debug, Clone, PartialEq)]
pub enum AdminDoctorHealthResponse {
    /// Admin endpoint returned 200 with a JSON report.
    Ok(Value),
    /// Key is not a master admin / endpoint returned 401/403/404/422.
    Skipped(u16),
    /// Unexpected HTTP error status.
    Error {
        /// HTTP status code.
        status: u16,
        /// Error detail.
        message: String,
    },
}

/// Validates whether redirecting from `origin` to `next` stays strictly on the same server
/// (same scheme+host+effective-port OR `http:80 -> https:443`, with no userinfo).
pub fn is_same_server_redirect(origin: &Url, next: &Url) -> bool {
    let next_scheme = next.scheme();
    if next_scheme != "http" && next_scheme != "https" {
        return false;
    }
    if !next.username().is_empty() || next.password().is_some() {
        return false;
    }
    let (Some(h1), Some(h2)) = (origin.host_str(), next.host_str()) else {
        return false;
    };
    if !h1.eq_ignore_ascii_case(h2) {
        return false;
    }
    let p1 = origin.port_or_known_default();
    let p2 = next.port_or_known_default();
    if origin.scheme() == next_scheme && p1 == p2 {
        return true;
    }
    origin.scheme() == "http" && p1 == Some(80) && next_scheme == "https" && p2 == Some(443)
}

/// Builds a `reqwest::Client` enforcing `sameServerRedirectsOnly` (max 10 hops).
pub fn build_same_server_client(timeout: Duration) -> Result<reqwest::Client, CliError> {
    let policy = Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            return attempt.error("Too many redirects");
        }
        let Some(first) = attempt.previous().first() else {
            return attempt.stop();
        };
        if is_same_server_redirect(first, attempt.url()) {
            attempt.follow()
        } else {
            let host = attempt.url().host_str().unwrap_or("<unknown>").to_string();
            attempt.error(format!("Refused redirect to different server: {host}"))
        }
    });

    reqwest::Client::builder()
        .redirect(policy)
        .timeout(timeout)
        .build()
        .map_err(|e| CliError::new(format!("Failed to initialize HTTP client: {e}")))
}

/// Wire-compatible OneUptime CLI HTTP client.
#[derive(Debug, Clone)]
pub struct ApiClient {
    base_url: String,
    api_key: String,
    http: reqwest::Client,
}

impl ApiClient {
    /// Creates a new API client targeting `base_url` with `api_key`.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Result<Self, CliError> {
        let http = build_same_server_client(Duration::from_secs(60))?;
        Ok(Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key: api_key.into(),
            http,
        })
    }

    /// Returns the base URL without trailing slash.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn api_headers(&self, accept: &str) -> Result<HeaderMap, CliError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_str(accept)
                .map_err(|e| CliError::new(format!("Invalid Accept header: {e}")))?,
        );
        if !self.api_key.is_empty() {
            let val = HeaderValue::from_str(&self.api_key)
                .map_err(|e| CliError::new(format!("Invalid APIKey header: {e}")))?;
            headers.insert("APIKey", val);
        }
        Ok(headers)
    }

    async fn send_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        extra_headers: HeaderMap,
        expect_text: bool,
    ) -> Result<ApiResponse, CliError> {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self.http.request(method, &url).headers(extra_headers);
        if let Some(payload) = body {
            req = req.json(&payload);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| CliError::new(format!("Request failed: {e}")))?;
        let status = resp.status().as_u16();
        let fields_left_out = header_string(resp.headers(), "x-oneuptime-fields-left-out");
        let retry_after = header_string(resp.headers(), "retry-after");
        let server_date = header_string(resp.headers(), "date");
        let raw_text = resp
            .text()
            .await
            .map_err(|e| CliError::new(format!("Failed reading response body: {e}")))?;

        if !(200..300).contains(&status) {
            let detail = extract_error_message(&raw_text);
            return Err(CliError::api(status, detail));
        }

        let parsed = if expect_text {
            Value::String(raw_text)
        } else if raw_text.trim().is_empty() {
            Value::Null
        } else {
            serde_json::from_str::<Value>(&raw_text).unwrap_or(Value::String(raw_text))
        };

        Ok(ApiResponse {
            body: parsed,
            status,
            fields_left_out,
            retry_after,
            server_date,
        })
    }

    /// `POST /api<api_path>` — create a resource.
    pub async fn create(
        &self,
        api_path: &str,
        data: Value,
        misc_data_props: Option<Value>,
    ) -> Result<ApiResponse, CliError> {
        let mut payload = serde_json::Map::new();
        payload.insert("data".to_string(), data);
        if let Some(misc) = misc_data_props {
            if misc.as_object().is_some_and(|m| !m.is_empty()) {
                payload.insert("miscDataProps".to_string(), misc);
            }
        }
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}"),
            Some(Value::Object(payload)),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/<id>/get-item` — fetch a single resource.
    pub async fn read(
        &self,
        api_path: &str,
        id: &str,
        select: Value,
    ) -> Result<ApiResponse, CliError> {
        let path = if id.is_empty() {
            format!("/api{api_path}")
        } else {
            format!("/api{api_path}/{id}/get-item")
        };
        self.send_json(
            reqwest::Method::POST,
            &path,
            Some(json!({ "select": select })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/get-list` — list resources.
    pub async fn list(
        &self,
        api_path: &str,
        query: Value,
        select: Value,
        skip: u64,
        limit: u64,
        sort: Value,
    ) -> Result<ApiResponse, CliError> {
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}/get-list"),
            Some(json!({
                "query": query,
                "select": select,
                "skip": skip,
                "limit": limit,
                "sort": sort,
            })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/count` — count resources matching a query.
    pub async fn count(&self, api_path: &str, query: Value) -> Result<ApiResponse, CliError> {
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}/count"),
            Some(json!({
                "query": query,
                "select": {},
                "skip": 0,
                "limit": 10,
                "sort": {},
            })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `POST /api<api_path>/count-by-group` — grouped resource counts.
    pub async fn count_by_group(
        &self,
        api_path: &str,
        query: Value,
        group_by: Value,
    ) -> Result<ApiResponse, CliError> {
        self.send_json(
            reqwest::Method::POST,
            &format!("/api{api_path}/count-by-group"),
            Some(json!({
                "query": query,
                "groupBy": group_by,
            })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `PUT /api<api_path>/<id>/` — update a resource.
    pub async fn update(
        &self,
        api_path: &str,
        id: &str,
        data: Value,
    ) -> Result<ApiResponse, CliError> {
        let path = if id.is_empty() {
            format!("/api{api_path}")
        } else {
            format!("/api{api_path}/{id}/")
        };
        self.send_json(
            reqwest::Method::PUT,
            &path,
            Some(json!({ "data": data })),
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// `DELETE /api<api_path>/<id>/` — delete a resource (omitting body when `misc_data_props` empty).
    pub async fn delete(
        &self,
        api_path: &str,
        id: &str,
        misc_data_props: Option<Value>,
    ) -> Result<ApiResponse, CliError> {
        let path = if id.is_empty() {
            format!("/api{api_path}")
        } else {
            format!("/api{api_path}/{id}/")
        };
        let body = misc_data_props.and_then(|misc| {
            if misc.as_object().is_some_and(|m| !m.is_empty()) {
                Some(json!({ "miscDataProps": misc }))
            } else {
                None
            }
        });
        self.send_json(
            reqwest::Method::DELETE,
            &path,
            body,
            self.api_headers("application/json")?,
            false,
        )
        .await
    }

    /// Unauthenticated `GET /api/version` check.
    pub async fn get_server_version(&self) -> Result<Option<String>, CliError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let resp = self
            .send_json(reqwest::Method::GET, "/api/version", None, headers, false)
            .await?;
        let ver = resp
            .body
            .get("version")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| is_semver_triplet(v))
            .map(ToOwned::to_owned);
        Ok(ver)
    }

    /// Verifies API key via `POST /api/project/get-list` (`limit: 1`).
    /// HTTP 422 counts as verified with `project: None` (limited-scope key).
    pub async fn read_key_project(&self) -> Result<Option<Value>, CliError> {
        match self
            .list(
                "/project",
                json!({}),
                json!({ "_id": true, "name": true }),
                0,
                1,
                json!({}),
            )
            .await
        {
            Ok(resp) => {
                let first = resp
                    .body
                    .get("data")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .cloned();
                Ok(first)
            }
            Err(err) if err.resolved_status() == Some(422) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// `GET /api/admin/health/doctor?live=true` for master-admin health diagnostics.
    pub async fn get_admin_doctor_health(&self) -> Result<AdminDoctorHealthResponse, CliError> {
        let url = format!("{}/api/admin/health/doctor?live=true", self.base_url);
        let resp = self
            .http
            .get(&url)
            .headers(self.api_headers("application/json")?)
            .send()
            .await
            .map_err(|e| CliError::new(format!("Request failed: {e}")))?;
        let status = resp.status().as_u16();
        let raw = resp
            .text()
            .await
            .map_err(|e| CliError::new(format!("Failed reading doctor health body: {e}")))?;
        if (200..300).contains(&status) {
            let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
            return Ok(AdminDoctorHealthResponse::Ok(parsed));
        }
        if matches!(status, 401 | 403 | 404 | 422) {
            return Ok(AdminDoctorHealthResponse::Skipped(status));
        }
        Ok(AdminDoctorHealthResponse::Error {
            status,
            message: extract_error_message(&raw),
        })
    }

    /// Posts to an `APIKey`-authenticated custom JSON or CSV endpoint under `/api/...`.
    pub async fn post_api(
        &self,
        path: &str,
        body: Value,
        accept_csv: bool,
    ) -> Result<ApiResponse, CliError> {
        let accept = if accept_csv {
            "text/csv"
        } else {
            "application/json"
        };
        self.send_json(
            reqwest::Method::POST,
            path,
            Some(body),
            self.api_headers(accept)?,
            accept_csv,
        )
        .await
    }

    /// Posts to a telemetry-ingestion endpoint authenticated via `x-oneuptime-token`.
    pub async fn post_ingest(
        base_url: &str,
        ingestion_key: &str,
        path: &str,
        body: Value,
    ) -> Result<ApiResponse, CliError> {
        let client = Self::new(base_url, "")?;
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        let val = HeaderValue::from_str(ingestion_key)
            .map_err(|e| CliError::new(format!("Invalid ingestion key header: {e}")))?;
        headers.insert("x-oneuptime-token", val);
        client
            .send_json(reqwest::Method::POST, path, Some(body), headers, false)
            .await
    }
}

/// Checks `^\d+\.\d+\.\d+$` for server version validation.
pub fn is_semver_triplet(v: &str) -> bool {
    let mut parts = v.split('.');
    let Some(a) = parts.next() else {
        return false;
    };
    let Some(b) = parts.next() else {
        return false;
    };
    let Some(c) = parts.next() else {
        return false;
    };
    parts.next().is_none()
        && !a.is_empty()
        && !b.is_empty()
        && !c.is_empty()
        && a.bytes().all(|x| x.is_ascii_digit())
        && b.bytes().all(|x| x.is_ascii_digit())
        && c.bytes().all(|x| x.is_ascii_digit())
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
}

fn extract_error_message(raw: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        if let Some(msg) = val
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| val.get("message").and_then(Value::as_str))
        {
            if !msg.trim().is_empty() {
                return msg.to_string();
            }
        }
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "Unknown error".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Bytes,
        extract::Path,
        http::{HeaderMap as AxumHeaders, StatusCode},
        routing::{delete, get, post, put},
        Json, Router,
    };
    use tokio::net::TcpListener;

    #[test]
    fn redirect_policy_enforces_same_server() -> Result<(), Box<dyn std::error::Error>> {
        let origin = Url::parse("http://oneuptime.local/api/version")?;
        assert!(is_same_server_redirect(
            &origin,
            &Url::parse("http://oneuptime.local/api/v2/version")?
        ));
        assert!(is_same_server_redirect(
            &origin,
            &Url::parse("https://oneuptime.local/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("https://evil.example/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("http://user:pass@oneuptime.local/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("http://oneuptime.local:8443/api/version")?
        ));
        assert!(!is_same_server_redirect(
            &origin,
            &Url::parse("ftp://oneuptime.local/api/version")?
        ));
        assert!(is_semver_triplet("18.7.0"));
        assert!(!is_semver_triplet("18.7"));
        assert!(!is_semver_triplet("18.7.0-rc1"));
        Ok(())
    }

    #[tokio::test]
    async fn api_client_exercises_all_routes_headers_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/api/version",
                get(|| async { Json(json!({ "version": "18.8.0" })) }),
            )
            .route(
                "/api/project/get-list",
                post(|headers: AxumHeaders| async move {
                    let key = headers
                        .get("APIKey")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    match key {
                        "valid-key" => (
                            StatusCode::OK,
                            Json(json!({ "data": [{ "_id": "p1", "name": "Prod" }] })),
                        ),
                        "limited-key" => (
                            StatusCode::UNPROCESSABLE_ENTITY,
                            Json(json!({ "error": "No read permission" })),
                        ),
                        _ => (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "Invalid API Key" })),
                        ),
                    }
                }),
            )
            .route(
                "/api/incident",
                post(|Json(body): Json<Value>| async move {
                    let mut h = AxumHeaders::new();
                    h.insert(
                        "x-oneuptime-fields-left-out",
                        HeaderValue::from_static("slug"),
                    );
                    (
                        StatusCode::OK,
                        h,
                        Json(json!({ "_id": "inc-1", "echo": body })),
                    )
                }),
            )
            .route(
                "/api/incident/{id}/get-item",
                post(|Path(id): Path<String>| async move {
                    Json(json!({ "_id": id, "title": "Outage" }))
                }),
            )
            .route(
                "/api/incident/get-list",
                post(|| async { Json(json!({ "data": [{ "_id": "inc-1" }], "count": 1 })) }),
            )
            .route(
                "/api/incident/count",
                post(|| async { Json(json!({ "count": 7 })) }),
            )
            .route(
                "/api/incident/count-by-group",
                post(|| async { Json(json!({ "groups": [], "hasMore": false })) }),
            )
            .route(
                "/api/incident/{id}/",
                put(
                    |Path(id): Path<String>, Json(body): Json<Value>| async move {
                        Json(json!({ "_id": id, "updated": body }))
                    },
                ),
            )
            .route(
                "/api/custom-role/{id}/",
                delete(|Path(id): Path<String>, body: Bytes| async move {
                    Json(json!({ "_id": id, "bodyLen": body.len() }))
                }),
            )
            .route(
                "/api/admin/health/doctor",
                get(|headers: AxumHeaders| async move {
                    let key = headers
                        .get("APIKey")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    match key {
                        "valid-key" => (StatusCode::OK, Json(json!({ "findings": [] }))),
                        "limited-key" => {
                            (StatusCode::FORBIDDEN, Json(json!({ "error": "forbidden" })))
                        }
                        _ => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": "boom" })),
                        ),
                    }
                }),
            )
            .route(
                "/telemetry/change-events/v1/ingest",
                post(|headers: AxumHeaders| async move {
                    let tok = headers
                        .get("x-oneuptime-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if tok == "ing-123" {
                        (StatusCode::OK, Json(json!({ "ingested": 1 })))
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({ "error": "bad token" })),
                        )
                    }
                }),
            )
            .route(
                "/api/cloud-cost/export",
                post(|| async { "Cost,Service\n10.0,EC2\n" }),
            )
            .route(
                "/api/redir-same",
                get(|| async {
                    let mut h = AxumHeaders::new();
                    h.insert("location", HeaderValue::from_static("/api/version"));
                    (StatusCode::FOUND, h)
                }),
            )
            .route(
                "/api/redir-evil",
                get(|| async {
                    let mut h = AxumHeaders::new();
                    h.insert(
                        "location",
                        HeaderValue::from_static("https://evil.example/steal"),
                    );
                    (StatusCode::FOUND, h)
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let client = ApiClient::new(&base, "valid-key")?;
        assert_eq!(client.base_url(), base);
        assert_eq!(
            client.get_server_version().await?.as_deref(),
            Some("18.8.0")
        );
        assert!(client.read_key_project().await?.is_some());

        let limited = ApiClient::new(&base, "limited-key")?;
        assert!(limited.read_key_project().await?.is_none());

        let bad = ApiClient::new(&base, "bad-key")?;
        assert!(bad.read_key_project().await.is_err());

        let created = client
            .create(
                "/incident",
                json!({ "title": "Test" }),
                Some(json!({ "email": "a@b.com" })),
            )
            .await?;
        assert_eq!(created.fields_left_out.as_deref(), Some("slug"));
        assert_eq!(created.body["echo"]["miscDataProps"]["email"], "a@b.com");

        let got = client.read("/incident", "inc-1", json!({})).await?;
        assert_eq!(got.body["title"], "Outage");

        let listed = client
            .list("/incident", json!({}), json!({}), 0, 10, json!({}))
            .await?;
        assert_eq!(listed.body["count"], 1);

        let cnt = client.count("/incident", json!({})).await?;
        assert_eq!(cnt.body["count"], 7);

        let grouped = client
            .count_by_group("/incident", json!({}), json!({ "severity": true }))
            .await?;
        assert_eq!(grouped.body["hasMore"], false);

        let upd = client
            .update("/incident", "inc-1", json!({ "title": "New" }))
            .await?;
        assert_eq!(upd.body["updated"]["data"]["title"], "New");

        // Delete with empty miscDataProps sends empty body; with miscDataProps sends body
        let del_empty = client.delete("/custom-role", "r1", None).await?;
        assert_eq!(del_empty.body["bodyLen"], 0);
        let del_with_misc = client
            .delete(
                "/custom-role",
                "r1",
                Some(json!({ "workflowsRunAs": "Default" })),
            )
            .await?;
        assert!(del_with_misc.body["bodyLen"].as_u64().unwrap_or(0) > 0);

        // Admin health doctor variants
        assert!(matches!(
            client.get_admin_doctor_health().await?,
            AdminDoctorHealthResponse::Ok(_)
        ));
        assert!(matches!(
            limited.get_admin_doctor_health().await?,
            AdminDoctorHealthResponse::Skipped(403)
        ));
        assert!(matches!(
            bad.get_admin_doctor_health().await?,
            AdminDoctorHealthResponse::Error { status: 500, .. }
        ));

        // Telemetry ingest + CSV post
        let ing = ApiClient::post_ingest(
            &base,
            "ing-123",
            "/telemetry/change-events/v1/ingest",
            json!({ "events": [] }),
        )
        .await?;
        assert_eq!(ing.body["ingested"], 1);

        let csv = client
            .post_api("/api/cloud-cost/export", json!({}), true)
            .await?;
        assert!(csv.body.as_str().unwrap_or("").contains("Cost,Service"));

        // Live redirect policy tests (same-server followed, cross-host refused)
        let same_resp = client
            .http
            .get(format!("{base}/api/redir-same"))
            .send()
            .await?;
        assert_eq!(same_resp.status(), StatusCode::OK);
        let evil_resp = client
            .http
            .get(format!("{base}/api/redir-evil"))
            .send()
            .await;
        assert!(evil_resp.is_err());

        server.abort();
        Ok(())
    }
}
