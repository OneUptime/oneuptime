//! Master-admin authentication middleware for `/api/admin/*` routes, matching
//! Node's `MasterAdminAuthorization.ts` (`isAuthorizedMasterAdminMiddleware` and
//! `isAuthorizedMasterAdminOrMasterApiKeyMiddleware`).

use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;
use ou_base_api::{extract_user_access_token, AuthResolver, ResolvedApiKey};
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

    let Some(token) = extract_user_access_token(headers) else {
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
    // Live check against PostgreSQL `"User"."isMasterAdmin"` so revoking master-admin
    // privileges or deleting an account takes effect before token expiry. Fail closed on
    // missing/deleted rows, invalid user IDs, or PostgreSQL errors (#16093).
    if is_master_admin {
        if let Some(pool) = pool {
            is_master_admin = match Uuid::parse_str(&claims.user_id) {
                Err(_) => false,
                Ok(uid) => match sqlx::query_scalar::<_, Option<bool>>(
                    r#"SELECT "isMasterAdmin" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(uid)
                .fetch_optional(pool)
                .await
                {
                    Ok(Some(live_flag)) => live_flag.unwrap_or(false),
                    Ok(None) => false,
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            user_id = %uid,
                            "failed to verify live master-admin status in PostgreSQL"
                        );
                        return Err(exception_answer(
                            ExceptionCode::ServerException,
                            "",
                            &req_id,
                        ));
                    }
                },
            };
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
