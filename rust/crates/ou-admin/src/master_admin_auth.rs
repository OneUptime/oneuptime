//! Master-admin authentication middleware for `/api/admin/*` routes, matching
//! Node's `MasterAdminAuthorization.ts` (`isAuthorizedMasterAdminMiddleware` and
//! `isAuthorizedMasterAdminOrMasterApiKeyMiddleware`).

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap};
use axum::middleware::Next;
use axum::response::Response;
use ou_base_api::{AuthResolver, ResolvedApiKey};
use ou_wire::ExceptionCode;
use sqlx::PgPool;
use uuid::Uuid;

use crate::answers::{exception_answer, request_id};
use crate::AdminState;

/// Authenticated master-admin identity inserted into request extensions after
/// middleware verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterAdminPrincipal {
    /// Acting master-admin user ID (`None` when authenticated via Master API key without one).
    pub user_id: Option<String>,
    /// `true` when authenticated via the instance-wide Master API key (`apikey` header).
    pub is_master_api_key: bool,
    /// The session the request's access token names (`sessionId`), for a
    /// change that waits until that session confirmed it's its person's
    /// (`MasterAdminAuthorization.assertSessionConfirmed`); `None` for the
    /// Master API key, and for a token that names none.
    pub session_id: Option<String>,
}

const ACCESS_TOKEN_REQUIRED_MSG: &str = "Unauthorized: Access token is required.";
const ACCESS_TOKEN_INVALID_MSG: &str = "Unauthorized: Invalid or expired access token.";
const USER_BLOCKED_MSG: &str = "This account has been blocked by an administrator.";
const MASTER_ADMIN_ONLY_MSG: &str = "Unauthorized: Only master admins can perform this action.";

/// Extracts a raw user session JWT from `Authorization: Bearer <token>`,
/// `user-token` header, or `user-token` cookie (matching Node's `UserMiddleware`).
fn extract_session_token(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            let trimmed = token.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    if let Some(cookie_hdr) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()) {
        for part in cookie_hdr.split(';') {
            let trimmed = part.trim();
            if let Some(val) = trimmed.strip_prefix("user-token=") {
                let token = val.trim().trim_matches('"');
                if !token.is_empty() {
                    return Some(token.to_string());
                }
            }
        }
    }

    None
}

fn extract_api_key(headers: &HeaderMap) -> Option<String> {
    headers
        .get("apikey")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

async fn verify_master_admin(
    state: &AdminState,
    headers: &HeaderMap,
    allow_master_api_key: bool,
) -> Result<MasterAdminPrincipal, Response> {
    let Some(resolver) = state.auth_resolver() else {
        return Err(exception_answer(
            ExceptionCode::NotAuthenticatedException,
            ACCESS_TOKEN_REQUIRED_MSG,
            &request_id(headers),
        ));
    };
    master_admin_of(
        resolver.as_ref(),
        state.postgres_pool(),
        headers,
        allow_master_api_key,
    )
    .await
}

/// The master admin a request comes from, as the `/api/admin/*` routes ask it: a signed-in
/// master admin's session, whether they are a master admin read again on `pool` (so a revoked
/// one is refused before their token expires), or, with `allow_master_api_key`, the
/// installation's Master API key. Anything else is the refusal to answer, in Node's words
/// (`MasterAdminAuthorization`). For a route served outside the admin routes that answers
/// master admins only, as the Admin Dashboard's health API does.
pub async fn master_admin_of(
    resolver: &dyn AuthResolver,
    pool: Option<&PgPool>,
    headers: &HeaderMap,
    allow_master_api_key: bool,
) -> Result<MasterAdminPrincipal, Response> {
    let req_id = request_id(headers);
    if allow_master_api_key {
        if let Some(raw_key) = extract_api_key(headers) {
            if let Ok(key_uuid) = Uuid::parse_str(&raw_key) {
                match resolver.resolve_api_key(key_uuid).await {
                    Ok(Some(ResolvedApiKey::Master {
                        master_admin_user_id,
                    })) => {
                        return Ok(MasterAdminPrincipal {
                            user_id: master_admin_user_id,
                            is_master_api_key: true,
                            session_id: None,
                        });
                    }
                    Ok(_) => {
                        return Err(exception_answer(
                            ExceptionCode::NotAuthorizedException,
                            MASTER_ADMIN_ONLY_MSG,
                            &req_id,
                        ));
                    }
                    Err(_) => {
                        return Err(exception_answer(
                            ExceptionCode::NotAuthenticatedException,
                            ACCESS_TOKEN_INVALID_MSG,
                            &req_id,
                        ));
                    }
                }
            }
            return Err(exception_answer(
                ExceptionCode::NotAuthenticatedException,
                ACCESS_TOKEN_INVALID_MSG,
                &req_id,
            ));
        }
    }

    let Some(token) = extract_session_token(headers) else {
        return Err(exception_answer(
            ExceptionCode::NotAuthenticatedException,
            ACCESS_TOKEN_REQUIRED_MSG,
            &req_id,
        ));
    };

    let claims = resolver.resolve_user_session(&token).await.map_err(|_| {
        exception_answer(
            ExceptionCode::NotAuthenticatedException,
            ACCESS_TOKEN_INVALID_MSG,
            &req_id,
        )
    })?;

    match resolver.is_user_blocked(&claims.user_id).await {
        Ok(true) => {
            return Err(exception_answer(
                ExceptionCode::NotAuthenticatedException,
                USER_BLOCKED_MSG,
                &req_id,
            ));
        }
        Ok(false) => {}
        Err(_) => {
            return Err(exception_answer(
                ExceptionCode::ServerException,
                "",
                &req_id,
            ));
        }
    }

    let mut is_master_admin = claims.is_master_admin;
    // Live check against PostgreSQL `"User"."isMasterAdmin"` when a user row exists so
    // revoking master-admin privileges takes effect before token expiry.
    if is_master_admin {
        if let (Some(pool), Ok(uid)) = (pool, Uuid::parse_str(&claims.user_id)) {
            if let Ok(Some(live_flag)) = sqlx::query_scalar::<_, Option<bool>>(
                r#"SELECT "isMasterAdmin" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .fetch_optional(pool)
            .await
            {
                is_master_admin = live_flag.unwrap_or(false);
            }
        }
    }

    if !is_master_admin {
        return Err(exception_answer(
            ExceptionCode::NotAuthorizedException,
            MASTER_ADMIN_ONLY_MSG,
            &req_id,
        ));
    }

    Ok(MasterAdminPrincipal {
        user_id: Some(claims.user_id),
        is_master_api_key: false,
        session_id: claims.session_id,
    })
}

/// Requires a signed-in master-admin user session (never a Master API key).
pub async fn require_master_admin_session(
    State(state): State<AdminState>,
    mut request: Request,
    next: Next,
) -> Response {
    match verify_master_admin(&state, request.headers(), false).await {
        Ok(principal) => {
            request.extensions_mut().insert(principal);
            next.run(request).await
        }
        Err(refusal) => refusal,
    }
}

/// Requires either a signed-in master-admin session or the instance-wide Master API key
/// (used for read-only `/api/admin/health` diagnostics).
pub async fn require_master_admin_or_api_key(
    State(state): State<AdminState>,
    mut request: Request,
    next: Next,
) -> Response {
    match verify_master_admin(&state, request.headers(), true).await {
        Ok(principal) => {
            request.extensions_mut().insert(principal);
            next.run(request).await
        }
        Err(refusal) => refusal,
    }
}
