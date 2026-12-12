//! Shared HTTP test helpers for `ou-domain-platform` integration tests.

#![allow(dead_code)]

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use serde_json::Value;
use tower::ServiceExt as _;

pub type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct HttpResponse {
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn text(&self) -> TestResult<String> {
        Ok(String::from_utf8(self.body.clone())?)
    }

    pub fn json(&self) -> TestResult<Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

pub async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Vec<u8>>,
) -> TestResult<HttpResponse> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder.body(match body {
        Some(bytes) => Body::from(bytes),
        None => Body::empty(),
    })?;
    let resp: Response<Body> = router.clone().oneshot(req).await?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let collected = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok(HttpResponse {
        status,
        headers: resp_headers,
        body: collected,
    })
}

pub async fn send_json(
    router: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    payload: &Value,
) -> TestResult<HttpResponse> {
    let mut all_headers = Vec::with_capacity(headers.len() + 1);
    all_headers.push(("content-type", "application/json"));
    all_headers.extend_from_slice(headers);
    let bytes = serde_json::to_vec(payload)?;
    send(router, method, uri, &all_headers, Some(bytes)).await
}

pub fn user_headers<'a>(user_id: &'a str, project_id: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("x-user-id", user_id),
        ("x-user-name", "Alice Admin"),
        ("tenantid", project_id),
        ("x-permissions", "ProjectOwner"),
    ]
}

pub fn member_headers<'a>(
    user_id: &'a str,
    project_id: &'a str,
    perms: &'a str,
) -> Vec<(&'a str, &'a str)> {
    vec![
        ("x-user-id", user_id),
        ("x-user-name", "Member User"),
        ("tenantid", project_id),
        ("x-permissions", perms),
    ]
}

pub fn api_key_headers(project_id: &str) -> Vec<(&str, &str)> {
    vec![
        ("apikey", "proj-secret-api-key"),
        ("tenantid", project_id),
        ("x-permissions", "ProjectOwner"),
    ]
}
