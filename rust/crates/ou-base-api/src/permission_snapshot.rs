//! Permission Snapshot Protocol (#13705):
//!
//! - `GET /api/permission-snapshot`: returns the signed-in user's global permission
//!   snapshot (`UserGlobalAccessPermission`) and, when `tenantid` names a project they
//!   belong to, their project permission snapshot (`UserTenantAccessPermission`), each
//!   paired with its SHA-256 hex digest.
//! - [`attach_permission_hash_headers`]: Axum middleware for `/api/*` responses that
//!   attaches `global-permissions-hash` and `project-permissions-hash` response headers
//!   whenever a signed-in user's current snapshot digest differs from the digest sent by
//!   the browser in the request headers.
//!
//! Matches Node's `PermissionSnapshotAPI.ts` and `PermissionSnapshots.ts`.

use crate::auth::{
    extract_request_id, extract_user_access_token, resolve_user_middleware, AuthRefusal,
    AuthRequestInput, AuthResolver, RefusedBy, HEADER_MCP_DELEGATION,
};
use crate::pg_auth::permissions::{global_json, tenant_snapshot_json};
use crate::router::{middleware_error_answer, route_error_answer};
use axum::extract::{Query, Request, State};
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use ou_db_pg::{DbError, UserGlobalAccessPermission, UserTenantAccessPermission, UserType};
use ou_wire::error::{build_error_response, ErrorField, ExceptionCode, WireErrorResponse};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// Route path mounted under `/api` (`PERMISSION_SNAPSHOT_ROUTE`).
pub const PERMISSION_SNAPSHOT_ROUTE: &str = "/permission-snapshot";

/// Header carrying the SHA-256 hex hash of the signed-in user's global permissions snapshot.
pub const GLOBAL_PERMISSIONS_HASH_HEADER: &str = "global-permissions-hash";

/// Header carrying the SHA-256 hex hash of the signed-in user's project permissions snapshot.
pub const PROJECT_PERMISSIONS_HASH_HEADER: &str = "project-permissions-hash";

/// Error returned when a non-user credential (e.g. API key) calls `GET /api/permission-snapshot`.
pub const NOT_A_PERSON_MESSAGE: &str =
    "Permission snapshots are kept for people signed in to OneUptime, not for API keys.";

/// Error returned when an unauthenticated caller calls `GET /api/permission-snapshot`.
pub const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// Pre-serialized permission snapshot JSON paired with its lowercase SHA-256 hex digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerializedPermissionSnapshot {
    /// Canonical JSON string produced identically to Node's `JSON.stringify(JSONFunctions.serialize(..))`.
    pub serialized_json: String,
    /// Lowercase SHA-256 hex digest of `serialized_json`.
    pub sha256_hex: String,
}

/// Computes lowercase SHA-256 hex digest matching Node's `UserPermissionUtil.computeSha256Hex`.
pub fn sha256_hex(value: &str) -> String {
    if value.is_empty() {
        return String::new();
    }
    ou_crypto::sha256_hex(value.as_bytes())
}

/// Serializes and hashes a user's global permissions snapshot.
pub fn serialize_global_snapshot(
    permission: &UserGlobalAccessPermission,
) -> SerializedPermissionSnapshot {
    let serialized_json = global_json(permission);
    let hash = sha256_hex(&serialized_json);
    SerializedPermissionSnapshot {
        serialized_json,
        sha256_hex: hash,
    }
}

/// Serializes and hashes a user's tenant permissions snapshot for `project_id`.
pub fn serialize_project_snapshot(
    project_id: &str,
    permission: &UserTenantAccessPermission,
) -> SerializedPermissionSnapshot {
    let serialized_json = tenant_snapshot_json(project_id, permission);
    let hash = sha256_hex(&serialized_json);
    SerializedPermissionSnapshot {
        serialized_json,
        sha256_hex: hash,
    }
}

fn snapshot_to_json(serialized: Option<SerializedPermissionSnapshot>) -> Value {
    let Some(serialized) = serialized else {
        return Value::Null;
    };
    let parsed: Value = serde_json::from_str(&serialized.serialized_json).unwrap_or(Value::Null);
    json!({
        "snapshot": parsed,
        "hash": serialized.sha256_hex,
    })
}

fn wire_error_to_response(wire: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(wire.body))).into_response()
}

fn refusal_to_response(refusal: &AuthRefusal, request_id: Option<&str>) -> Response {
    wire_error_to_response(match refusal.refused_by {
        RefusedBy::Middleware => middleware_error_answer(&refusal.error, request_id),
        RefusedBy::ErrorHandler => route_error_answer(&refusal.error, request_id),
    })
}

/// Builds the Axum router serving `GET /permission-snapshot` (mounted under `/api`).
pub fn permission_snapshot_router(resolver: Arc<dyn AuthResolver>) -> Router {
    Router::new()
        .route(PERMISSION_SNAPSHOT_ROUTE, get(handle_permission_snapshot))
        .with_state(resolver)
}

async fn handle_permission_snapshot(
    State(resolver): State<Arc<dyn AuthResolver>>,
    headers: HeaderMap,
    Query(query_params): Query<HashMap<String, String>>,
) -> Response {
    let request_id = extract_request_id(&headers);
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params,
        headers,
        body: None,
    };
    let props = match resolve_user_middleware(resolver.as_ref(), &input).await {
        Ok(props) => props,
        Err(refusal) => return refusal_to_response(&refusal, request_id.as_deref()),
    };

    if props.user_type == UserType::Public {
        let err = DbError::NotAuthenticated(AUTHENTICATION_REQUIRED_MESSAGE.to_string());
        return wire_error_to_response(middleware_error_answer(&err, request_id.as_deref()));
    }

    if props.user_id.is_none() {
        let wire = build_error_response(
            ExceptionCode::NotAuthorizedException,
            NOT_A_PERSON_MESSAGE,
            ErrorField::Error,
            None,
            request_id.as_deref(),
            None,
        );
        return wire_error_to_response(wire);
    }

    let global_snapshot = props
        .user_global_access_permission
        .as_ref()
        .map(serialize_global_snapshot);

    let project_snapshot = props.tenant_id.as_deref().and_then(|tid| {
        props
            .user_tenant_access_permission
            .get(&tid.to_ascii_lowercase())
            .filter(|tp| !tp.is_sso_sign_in_awaited)
            .map(|tp| serialize_project_snapshot(tid, tp))
    });

    (
        StatusCode::OK,
        Json(json!({
            "globalPermissions": snapshot_to_json(global_snapshot),
            "projectPermissions": snapshot_to_json(project_snapshot),
        })),
    )
        .into_response()
}

fn is_api_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower == "/api" || lower.starts_with("/api/")
}

fn parse_query_params(raw_query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(query) = raw_query else {
        return map;
    };
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut split = pair.splitn(2, '=');
        let Some(k) = split.next() else {
            continue;
        };
        let v = split.next().unwrap_or_default();
        if !k.is_empty() {
            map.insert(k.to_string(), v.to_string());
        }
    }
    map
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn response_is_publicly_cacheable(response: &Response) -> bool {
    response
        .headers()
        .get(CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|cc| {
            cc.split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("public"))
        })
}

/// Axum middleware that attaches `global-permissions-hash` and
/// `project-permissions-hash` response headers on `/api/*` responses for
/// signed-in users whenever their server-side permission snapshot hash differs
/// from the hash sent in the request headers (#13705).
///
/// Runs after the inner route so writes that mutate memberships (e.g. creating a
/// new project or accepting an invitation) immediately emit the updated hash.
/// Never runs for anonymous, API-key, MCP delegation, non-`/api`, `401`/`5xx`,
/// or publicly cacheable responses.
pub async fn attach_permission_hash_headers(
    State(resolver): State<Arc<dyn AuthResolver>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let headers = request.headers();
    let is_signed_in_browser_api_request = is_api_path(path)
        && !headers.contains_key("apikey")
        && !headers.contains_key(HEADER_MCP_DELEGATION)
        && extract_user_access_token(headers).is_some();

    if !is_signed_in_browser_api_request {
        return next.run(request).await;
    }

    let sent_global_hash = header_str(headers, GLOBAL_PERMISSIONS_HASH_HEADER);
    let sent_project_hash = header_str(headers, PROJECT_PERMISSIONS_HASH_HEADER);
    let auth_input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: parse_query_params(request.uri().query()),
        headers: headers.clone(),
        body: None,
    };

    let mut response = next.run(request).await;

    let status = response.status();
    if status == StatusCode::UNAUTHORIZED
        || status.is_server_error()
        || response_is_publicly_cacheable(&response)
    {
        return response;
    }

    let Ok(props) = resolve_user_middleware(resolver.as_ref(), &auth_input).await else {
        return response;
    };

    if props.user_id.is_none() {
        return response;
    }

    if let Some(global) = props.user_global_access_permission.as_ref() {
        let snap = serialize_global_snapshot(global);
        if sent_global_hash.as_deref() != Some(snap.sha256_hex.as_str()) {
            if let Ok(val) = HeaderValue::from_str(&snap.sha256_hex) {
                response
                    .headers_mut()
                    .insert(HeaderName::from_static(GLOBAL_PERMISSIONS_HASH_HEADER), val);
            }
        }
    }

    if let Some(tid) = props.tenant_id.as_deref() {
        if let Some(tp) = props
            .user_tenant_access_permission
            .get(&tid.to_ascii_lowercase())
            .filter(|tp| !tp.is_sso_sign_in_awaited)
        {
            let snap = serialize_project_snapshot(tid, tp);
            if sent_project_hash.as_deref() != Some(snap.sha256_hex.as_str()) {
                if let Ok(val) = HeaderValue::from_str(&snap.sha256_hex) {
                    response.headers_mut().insert(
                        HeaderName::from_static(PROJECT_PERMISSIONS_HASH_HEADER),
                        val,
                    );
                }
            }
        }
    }

    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use axum::body::Body;
    use axum::middleware;
    use http_body_util::BodyExt;
    use ou_db_pg::UserPermission;
    use tower::ServiceExt;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const JWT_SECRET: &str = "permission-snapshot-test-secret";
    const USER_ID: &str = "11111111-1111-4111-8111-111111111111";
    const PROJECT_ID: &str = "22222222-2222-4222-8222-222222222222";
    const OTHER_PROJECT_ID: &str = "33333333-3333-4333-8333-333333333333";

    fn resolver_with_member(
    ) -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error>> {
        let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
        resolver.add_project(ProjectAuthState {
            project_id: PROJECT_ID.to_string(),
            is_blocked: false,
            requires_sso: false,
            current_plan: None,
            is_subscription_unpaid: false,
        });
        resolver.add_project(ProjectAuthState {
            project_id: OTHER_PROJECT_ID.to_string(),
            is_blocked: false,
            requires_sso: false,
            current_plan: None,
            is_subscription_unpaid: false,
        });
        resolver.set_user_global_permissions(
            USER_ID,
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT_ID.to_string()],
                global_permissions: vec![
                    "Public".to_string(),
                    "User".to_string(),
                    "CurrentUser".to_string(),
                ],
            },
        );
        resolver.set_user_tenant_permissions(
            USER_ID,
            PROJECT_ID,
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission {
                        permission: "ProjectOwner".to_string(),
                        label_ids: vec![],
                        is_block_permission: false,
                        scope: None,
                        team_id: None,
                        team_name: None,
                    },
                    UserPermission {
                        permission: "ProjectUser".to_string(),
                        label_ids: vec![],
                        is_block_permission: false,
                        scope: None,
                        team_id: None,
                        team_name: None,
                    },
                ],
                is_sso_sign_in_awaited: false,
            },
            vec![],
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: USER_ID.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: Some((chrono::Utc::now() + chrono::Duration::hours(1)).timestamp()),
        })?;
        Ok((resolver, token))
    }

    async fn read_json(resp: Response) -> Result<Value, Box<dyn std::error::Error>> {
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok(serde_json::from_slice(&bytes)?)
    }

    #[tokio::test]
    async fn snapshot_route_returns_global_and_project_snapshots_with_matching_hashes() -> TestResult
    {
        let (resolver, token) = resolver_with_member()?;
        let resolver_dyn: Arc<dyn AuthResolver> = resolver.clone();
        let app = Router::new().nest("/api", permission_snapshot_router(resolver_dyn));

        // 1. Global only (no tenantid)
        let req = Request::builder()
            .uri("/api/permission-snapshot")
            .header("cookie", format!("user-token={token}"))
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await?;
        assert_eq!(
            body["globalPermissions"]["snapshot"]["_type"],
            json!("UserGlobalAccessPermission")
        );
        assert_eq!(
            body["globalPermissions"]["snapshot"]["globalPermissions"],
            json!(["Public", "User", "CurrentUser"])
        );
        let global_hash = body["globalPermissions"]["hash"]
            .as_str()
            .ok_or("global hash")?
            .to_string();
        assert_eq!(global_hash.len(), 64);
        assert!(body["projectPermissions"].is_null());

        // 2. With tenantid the user belongs to
        let req = Request::builder()
            .uri("/api/permission-snapshot")
            .header("cookie", format!("user-token={token}"))
            .header("tenantid", PROJECT_ID)
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await?;
        assert_eq!(body["globalPermissions"]["hash"], json!(global_hash));
        assert_eq!(
            body["projectPermissions"]["snapshot"]["_type"],
            json!("UserTenantAccessPermission")
        );
        assert_eq!(
            body["projectPermissions"]["snapshot"]["projectId"],
            json!({ "_type": "ObjectID", "value": PROJECT_ID })
        );
        assert_eq!(
            body["projectPermissions"]["hash"].as_str().map(str::len),
            Some(64)
        );

        // 3. With tenantid the user is NOT a member of -> projectPermissions is null
        let req = Request::builder()
            .uri("/api/permission-snapshot")
            .header("cookie", format!("user-token={token}"))
            .header("tenantid", OTHER_PROJECT_ID)
            .body(Body::empty())?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await?;
        assert!(body["projectPermissions"].is_null());

        Ok(())
    }

    #[tokio::test]
    async fn snapshot_route_rejects_anonymous_and_api_key_callers() -> TestResult {
        let (resolver, _) = resolver_with_member()?;
        let api_key = Uuid::new_v4();
        resolver.add_project_api_key(
            api_key,
            PROJECT_ID,
            Uuid::new_v4().to_string(),
            "ci-key",
            UserTenantAccessPermission {
                permissions: vec![],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        let resolver_dyn: Arc<dyn AuthResolver> = resolver;
        let app = Router::new().nest("/api", permission_snapshot_router(resolver_dyn));

        // Anonymous -> 401
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/permission-snapshot")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // API key -> 422 NotAuthorizedException with NOT_A_PERSON_MESSAGE
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/permission-snapshot")
                    .header("apikey", api_key.to_string())
                    .header("tenantid", PROJECT_ID)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let body = read_json(resp).await?;
        assert_eq!(body["error"], json!(NOT_A_PERSON_MESSAGE));

        Ok(())
    }

    #[tokio::test]
    async fn middleware_emits_hash_headers_only_when_changed_and_skips_public_cache() -> TestResult
    {
        let (resolver, token) = resolver_with_member()?;
        let resolver_dyn: Arc<dyn AuthResolver> = resolver.clone();
        let app = Router::new()
            .nest(
                "/api",
                permission_snapshot_router(Arc::clone(&resolver_dyn)),
            )
            .route("/api/ping", get(|| async { Json(json!({ "ok": true })) }))
            .route(
                "/api/public-cached",
                get(|| async {
                    let mut resp = Json(json!({ "ok": true })).into_response();
                    resp.headers_mut().insert(
                        CACHE_CONTROL,
                        HeaderValue::from_static("public, max-age=60"),
                    );
                    resp
                }),
            )
            .layer(middleware::from_fn_with_state(
                resolver_dyn,
                attach_permission_hash_headers,
            ));

        // First call without sent hashes -> server emits both hashes.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/ping")
                    .header("cookie", format!("user-token={token}"))
                    .header("tenantid", PROJECT_ID)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let g_hash = resp
            .headers()
            .get(GLOBAL_PERMISSIONS_HASH_HEADER)
            .and_then(|v| v.to_str().ok())
            .ok_or("missing global hash")?
            .to_string();
        let p_hash = resp
            .headers()
            .get(PROJECT_PERMISSIONS_HASH_HEADER)
            .and_then(|v| v.to_str().ok())
            .ok_or("missing project hash")?
            .to_string();
        assert_eq!(g_hash.len(), 64);
        assert_eq!(p_hash.len(), 64);

        // Second call echoing matching hashes -> server omits both headers.
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/ping")
                    .header("cookie", format!("user-token={token}"))
                    .header("tenantid", PROJECT_ID)
                    .header(GLOBAL_PERMISSIONS_HASH_HEADER, &g_hash)
                    .header(PROJECT_PERMISSIONS_HASH_HEADER, &p_hash)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(GLOBAL_PERMISSIONS_HASH_HEADER).is_none());
        assert!(resp
            .headers()
            .get(PROJECT_PERMISSIONS_HASH_HEADER)
            .is_none());

        // Publicly cached response -> never attaches user-specific hashes.
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/public-cached")
                    .header("cookie", format!("user-token={token}"))
                    .header("tenantid", PROJECT_ID)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(GLOBAL_PERMISSIONS_HASH_HEADER).is_none());
        assert!(resp
            .headers()
            .get(PROJECT_PERMISSIONS_HASH_HEADER)
            .is_none());

        // Malformed bearer JWT triggers `refusal_to_response` on `GET /permission-snapshot`.
        let snap_router = permission_snapshot_router(resolver);
        let bad_resp = snap_router
            .oneshot(
                Request::builder()
                    .uri(PERMISSION_SNAPSHOT_ROUTE)
                    .header("authorization", "Bearer not-a-valid-jwt")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(bad_resp.status(), StatusCode::UNAUTHORIZED);

        Ok(())
    }
}
