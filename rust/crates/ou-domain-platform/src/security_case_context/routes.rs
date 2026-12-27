//! HTTP route handlers for `POST /api/security-case-context/{matches,impact,story}`
//! (Node's `Server/API/SecurityCaseContextAPI.ts`).

use super::impact::build_case_impact;
use super::matches::{build_case_matches, with_unvouched_addresses};
use super::story::build_case_story;
use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Envelope};
use crate::dashboards_integrations::dashboard_pg_service;
use crate::security_data::SECURITY_EVENT_READER;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_http_kit::SsrfPolicy;
use ou_wire::ExceptionCode;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

fn read_case_id(body: &Value) -> Result<Uuid, PlatformError> {
    let raw = body
        .get("caseId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    Uuid::parse_str(raw).map_err(|_| PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: "A valid case ID is required.".to_string(),
    })
}

fn db_error_response(error: DbError) -> Response {
    PlatformError::thrown(error).into_response()
}

fn no_database_response() -> Response {
    PlatformError::Thrown {
        code: ExceptionCode::ServerException,
        message: "The project's database is not reachable.".to_string(),
    }
    .into_response()
}

fn case_not_found_response() -> Response {
    PlatformError::Thrown {
        code: ExceptionCode::NotFoundException,
        message: "This case could not be found.".to_string(),
    }
    .into_response()
}

async fn authorize_context_request<'a>(
    state: &'a Arc<PlatformDomainState>,
    headers: &'a RequestHeaders,
    raw_body: &'a Bytes,
) -> Result<(Uuid, Uuid, InteractionProps, &'a PgPool, Arc<PgService>), Response> {
    let body: Value = serde_json::from_slice(raw_body).unwrap_or(Value::Null);
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        SECURITY_EVENT_READER,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &body,
    )
    .await
    {
        return Err(refused);
    }

    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return Err(refused.into_response()),
    };
    let project_id = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| {
            PlatformError::Thrown {
                code: ExceptionCode::NotAuthorizedException,
                message: "Project context is required.".to_string(),
            }
            .into_response()
        })?;
    let case_id = read_case_id(&body).map_err(IntoResponse::into_response)?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(no_database_response());
    };
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));

    Ok((project_id, case_id, props, pool, service))
}

/// `POST /api/security-case-context/matches`
pub(crate) async fn post_matches(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, case_id, props, pool, service) =
        match authorize_context_request(&state, &headers, &body).await {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let clickhouse = state.store.clickhouse_client();
    let now = state.config.now();

    match build_case_matches(pool, &service, clickhouse, project_id, case_id, &props, now).await {
        Ok(Some(matches)) => {
            let policy = SsrfPolicy::default();
            let enriched = with_unvouched_addresses(pool, &policy, project_id, matches).await;
            Json(enriched).into_response()
        }
        Ok(None) => case_not_found_response(),
        Err(err) => db_error_response(err),
    }
}

/// `POST /api/security-case-context/impact`
pub(crate) async fn post_impact(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, case_id, props, pool, service) =
        match authorize_context_request(&state, &headers, &body).await {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let clickhouse = state.store.clickhouse_client();
    let now = state.config.now();

    match build_case_impact(
        pool,
        &service,
        clickhouse,
        state.store.as_ref(),
        project_id,
        case_id,
        &props,
        now,
    )
    .await
    {
        Ok(Some(impact)) => Json(impact).into_response(),
        Ok(None) => case_not_found_response(),
        Err(err) => db_error_response(err),
    }
}

/// `POST /api/security-case-context/story`
pub(crate) async fn post_story(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let (project_id, case_id, props, pool, service) =
        match authorize_context_request(&state, &headers, &body).await {
            Ok(ok) => ok,
            Err(resp) => return resp,
        };
    let clickhouse = state.store.clickhouse_client();
    let now = state.config.now();

    match build_case_story(pool, &service, clickhouse, project_id, case_id, &props, now).await {
        Ok(Some(story)) => Json(story).into_response(),
        Ok(None) => case_not_found_response(),
        Err(err) => db_error_response(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn db_error_response_keeps_payment_required_status() {
        let resp = db_error_response(DbError::PaymentRequired(
            "Upgrade your plan to use this feature.".to_string(),
        ));
        assert_eq!(resp.status(), StatusCode::PAYMENT_REQUIRED);
        assert_eq!(
            db_error_response(DbError::Forbidden("blocked".to_string())).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            db_error_response(DbError::NotAuthorized("denied".to_string())).status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            db_error_response(DbError::NotAuthenticated("login".to_string())).status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            db_error_response(DbError::Conflict("conflict".to_string())).status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            db_error_response(DbError::SsoRequired("sso".to_string())).status(),
            StatusCode::NOT_ACCEPTABLE
        );
        assert_eq!(
            db_error_response(DbError::TenantNotFound("tenant".to_string())).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            db_error_response(DbError::Database("internal".to_string())).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
}
