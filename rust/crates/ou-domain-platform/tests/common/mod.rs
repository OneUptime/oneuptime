//! Shared HTTP test helpers for `ou-domain-platform` integration tests.

#![allow(dead_code)]

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_platform::state::PlatformDomainState;
use ou_domain_platform::{build_router, PlatformAuth};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use tower::ServiceExt as _;
use uuid::Uuid;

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

/// The resolver every test router tells its callers apart with. Each test
/// uses projects of its own, so they share it safely.
pub fn resolver() -> Arc<InMemoryAuthResolver> {
    static RESOLVER: OnceLock<Arc<InMemoryAuthResolver>> = OnceLock::new();
    Arc::clone(RESOLVER.get_or_init(|| Arc::new(InMemoryAuthResolver::default())))
}

/// The platform's router, telling callers apart through [`resolver`].
pub fn router(state: Arc<PlatformDomainState>) -> Router {
    build_router(state, PlatformAuth::new(resolver()))
}

/// A header value that lives as long as the test: header lists are `&str`s.
fn leak(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

fn register_project(project_id: &str) {
    resolver().add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
}

/// `perms` (comma-separated permission names) as allow rows, each narrowed
/// to `labels`.
fn rows(perms: &str, labels: &[String]) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: perms
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| UserPermission {
                label_ids: labels.to_vec(),
                ..UserPermission::allow(name)
            })
            .collect(),
        is_sso_sign_in_awaited: false,
    }
}

/// The `authorization` value of a signed-in session of `user_id`.
pub fn bearer(user_id: &str) -> &'static str {
    let claims = UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    };
    let token = resolver().sign_user_jwt(&claims).unwrap_or_default();
    leak(format!("Bearer {token}"))
}

/// A project owner's session in `project_id`.
pub fn user_headers<'a>(user_id: &'a str, project_id: &'a str) -> Vec<(&'a str, &'a str)> {
    member_headers(user_id, project_id, "ProjectOwner")
}

/// The session of a member of `project_id` holding `perms` (comma-separated).
pub fn member_headers<'a>(
    user_id: &'a str,
    project_id: &'a str,
    perms: &'a str,
) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    resolver().set_user_tenant_permissions(user_id, project_id, rows(perms, &[]), Vec::new());
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// The session of a member of `project_id` whose `perms` reach only records
/// with a label.
pub fn labelled_member_headers<'a>(
    user_id: &'a str,
    project_id: &'a str,
    perms: &'a str,
) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    let labels = [Uuid::new_v4().to_string()];
    resolver().set_user_tenant_permissions(user_id, project_id, rows(perms, &labels), Vec::new());
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// A signed-in session naming `project_id`, of someone who is not its member.
pub fn outsider_headers<'a>(user_id: &'a str, project_id: &'a str) -> Vec<(&'a str, &'a str)> {
    register_project(project_id);
    vec![("authorization", bearer(user_id)), ("tenantid", project_id)]
}

/// A project API key of `project_id` with every permission of its owner.
pub fn api_key_headers(project_id: &str) -> Vec<(&str, &str)> {
    project_api_key_headers(project_id, false)
}

/// A project API key of `project_id`, read-only when `is_read_only`.
pub fn project_api_key_headers(project_id: &str, is_read_only: bool) -> Vec<(&str, &str)> {
    register_project(project_id);
    let key = Uuid::new_v4();
    resolver().add_project_api_key(
        key,
        project_id,
        Uuid::new_v4().to_string(),
        "Test API key",
        rows("ProjectOwner", &[]),
        is_read_only,
    );
    vec![("apikey", leak(key.to_string())), ("tenantid", project_id)]
}

/// The instance's master API key, naming `project_id`.
pub fn master_api_key_headers(project_id: &str) -> Vec<(&str, &str)> {
    static KEY: OnceLock<Uuid> = OnceLock::new();
    let key = *KEY.get_or_init(Uuid::new_v4);
    resolver().set_master_api_key(key, Some(Uuid::new_v4().to_string()));
    register_project(project_id);
    vec![("apikey", leak(key.to_string())), ("tenantid", project_id)]
}
