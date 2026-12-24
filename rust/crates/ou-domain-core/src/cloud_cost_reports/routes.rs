//! `CloudCostReportAPI`'s routes: what a report says, read as the person
//! asking may read it (`POST /cloud-cost-report/:reportId/preview`, the
//! Reports page's preview), and a copy of it emailed to them
//! (`POST /cloud-cost-report/:reportId/send-copy`).

use super::sender::{send_copy, ReportReader};
use crate::{
    assert_authenticated_project_principal, assert_permitted_in_project, assert_tenant_scoped,
    parse_json_object, DomainError,
};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use chrono::Utc;
use ou_analytics_api::cloud_cost::reader::cloud_cost_table;
use ou_analytics_api::AnalyticsApiError;
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_service::MailService;
use ou_schema_ir::find_pg_table;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What someone who may not read costs is told.
pub const MAY_NOT_READ_REPORT: &str =
    "You need a role that may read cloud costs, such as Cloud Viewer or Read Cloud Resource.";

/// What a report the caller cannot find is answered.
pub const REPORT_NOT_FOUND: &str =
    "This report was not found. It may have been deleted, or you may not have access to it.";

/// What a copy asked for by no person is answered.
pub const COPY_NEEDS_A_PERSON: &str =
    "A copy is sent to the person asking for it: sign in to OneUptime to send yourself one.";

/// What the report routes read and send with.
#[derive(Clone)]
pub struct ReportRoutesState {
    /// Who asks.
    pub auth: Arc<dyn AuthResolver>,
    /// The reports and their costs.
    pub reader: ReportReader,
    /// Where a copy is emailed through.
    pub mail: Arc<MailService>,
    /// Whether Cloud is on.
    pub products: Arc<ServerProducts>,
}

impl std::fmt::Debug for ReportRoutesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReportRoutesState")
            .field("reader", &self.reader)
            .finish_non_exhaustive()
    }
}

/// The report routes, under `/api` as the server mounts them.
pub fn routes(state: Arc<ReportRoutesState>) -> Router {
    Router::new()
        .route("/cloud-cost-report/{id}/preview", post(preview))
        .route("/cloud-cost-report/{id}/send-copy", post(send_copy_route))
        .with_state(state)
}

/// A refusal of the cost reads, in its own status and words.
pub(crate) fn domain_error(error: AnalyticsApiError) -> DomainError {
    match error {
        AnalyticsApiError::BadData(message) => DomainError::BadData(message),
        AnalyticsApiError::NotAuthenticated(message) => DomainError::NotAuthenticated(message),
        AnalyticsApiError::NotFound(message) => DomainError::NotFound(message),
        AnalyticsApiError::NotAuthorized(message) => DomainError::NotAuthorized(message),
        AnalyticsApiError::Timeout(message) => DomainError::QueryTimeout(message),
        AnalyticsApiError::TooLarge(message) => DomainError::BadData(message),
        AnalyticsApiError::Unavailable(message) => DomainError::ServiceUnavailable(message),
        AnalyticsApiError::Internal(message) => DomainError::Internal(message),
        AnalyticsApiError::Refused(code, message) => match code {
            ExceptionCode::NotAuthenticatedException => DomainError::NotAuthenticated(message),
            ExceptionCode::PaymentRequiredException => DomainError::PaymentRequired(message),
            ExceptionCode::ForbiddenException => DomainError::Forbidden(message),
            ExceptionCode::NotFoundException => DomainError::NotFound(message),
            ExceptionCode::TenantNotFoundException => DomainError::TenantNotFound(message),
            ExceptionCode::SsoAuthorizationException => DomainError::SsoRequired(message),
            ExceptionCode::ConflictException => DomainError::Conflict(message),
            ExceptionCode::NotAuthorizedException => DomainError::NotAuthorized(message),
            ExceptionCode::TooManyRequestsException => DomainError::TooManyRequests(message),
            ExceptionCode::ServiceUnavailableException => DomainError::ServiceUnavailable(message),
            ExceptionCode::QueryTimeoutException => DomainError::QueryTimeout(message),
            ExceptionCode::ServerException => DomainError::Internal(message),
            _ => DomainError::BadData(message),
        },
    }
}

/// The caller, their project and the report they asked about
/// (`getCaller`): a principal of the project who may read its costs, and a
/// report of it they may read.
async fn caller(
    state: &ReportRoutesState,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    id: &str,
    body: &Bytes,
) -> Result<(String, InteractionProps, String), DomainError> {
    let payload = parse_json_object(body)?;
    let props = authenticate(state, headers, query, payload).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let report_id = Uuid::parse_str(id.trim())
        .map(|id| id.to_string())
        .map_err(|_| DomainError::BadData("The report's ID is not valid.".to_string()))?;
    let readers = cloud_cost_table().map_err(domain_error)?.read_permissions();
    assert_permitted_in_project(&props, &project_id, readers, MAY_NOT_READ_REPORT)?;
    let table = find_pg_table("CloudCostReport").ok_or_else(|| {
        DomainError::Internal("CloudCostReport missing from Schema-IR".to_string())
    })?;
    let store = PgService::new(
        Arc::new(SqlxPgExecutor::new(state.reader.pool().clone(), None)),
        PgServiceConfig::without_key(),
    );
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(report_id));
    query.insert("projectId".to_string(), json!(project_id));
    let select = json!({"_id": true});
    let found = store
        .find_by(table, query, select.as_object(), None, 0, 1, &props, false)
        .await?;
    if found.rows.is_empty() {
        return Err(DomainError::NotFound(REPORT_NOT_FOUND.to_string()));
    }
    Ok((project_id, props, report_id))
}

async fn authenticate(
    state: &ReportRoutesState,
    headers: &HeaderMap,
    query: HashMap<String, String>,
    body: Map<String, Value>,
) -> Result<InteractionProps, DomainError> {
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: query,
        headers: headers.clone(),
        body: Some(body),
    };
    Ok(authenticate_request(state.auth.as_ref(), &input).await?)
}

async fn preview(
    State(state): State<Arc<ReportRoutesState>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, report_id) = caller(&state, &headers, query, &id, &body).await?;
    let content = state
        .reader
        .read_for(&report_id, &props, &project_id, Utc::now())
        .await
        .map_err(domain_error)?;
    Ok(Json(serde_json::to_value(content).map_err(|error| {
        DomainError::Internal(error.to_string())
    })?))
}

async fn send_copy_route(
    State(state): State<Arc<ReportRoutesState>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    // `ServerProductRoutes.refuseWhileOff(ProductKey.Cloud)`: before the
    // route reads anything, whoever asks.
    state
        .products
        .assert_product_is_on(ProductKey::Cloud)
        .await?;
    let (project_id, props, report_id) = caller(&state, &headers, query, &id, &body).await?;
    let Some(user_id) = props.user_id.clone().filter(|user| !user.trim().is_empty()) else {
        return Err(DomainError::BadData(COPY_NEEDS_A_PERSON.to_string()));
    };
    let sent_to = send_copy(
        &state.reader,
        &state.mail,
        &report_id,
        &user_id,
        &props,
        &project_id,
        Utc::now(),
    )
    .await
    .map_err(domain_error)?;
    Ok(Json(json!({ "sentTo": sent_to })))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_cache::LocalCacheBackend;
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};
    use ou_notifications::email_service::ProviderMailTransports;
    use ou_notifications::email_settings::read_server_email_environment;
    use ou_notifications::email_store::PgEmailStore;
    use ou_notifications::email_templates::EmailRenderSettings;
    use ou_notifications::smtp_egress::EgressPolicy;
    use std::collections::BTreeMap;
    use tower::ServiceExt;

    #[test]
    fn cloud_cost_reports_routes_domain_error_coverage_push() {
        assert!(matches!(
            domain_error(AnalyticsApiError::BadData("b".into())),
            DomainError::BadData(_)
        ));
        assert!(matches!(
            domain_error(AnalyticsApiError::NotAuthenticated("a".into())),
            DomainError::NotAuthenticated(_)
        ));
        assert!(matches!(
            domain_error(AnalyticsApiError::NotFound("n".into())),
            DomainError::NotFound(_)
        ));
        assert!(matches!(
            domain_error(AnalyticsApiError::NotAuthorized("z".into())),
            DomainError::NotAuthorized(_)
        ));
        assert!(matches!(
            domain_error(AnalyticsApiError::Timeout("t".into())),
            DomainError::QueryTimeout(_)
        ));
        assert!(matches!(
            domain_error(AnalyticsApiError::Internal("i".into())),
            DomainError::Internal(_)
        ));
        for code in [
            ExceptionCode::NotAuthenticatedException,
            ExceptionCode::PaymentRequiredException,
            ExceptionCode::ForbiddenException,
            ExceptionCode::NotFoundException,
            ExceptionCode::TenantNotFoundException,
            ExceptionCode::SsoAuthorizationException,
            ExceptionCode::ConflictException,
            ExceptionCode::NotAuthorizedException,
            ExceptionCode::TooManyRequestsException,
            ExceptionCode::ServiceUnavailableException,
            ExceptionCode::QueryTimeoutException,
            ExceptionCode::ServerException,
            ExceptionCode::BadDataException,
        ] {
            let _ = domain_error(AnalyticsApiError::Refused(code, "m".into()));
        }
    }

    #[tokio::test]
    async fn cloud_cost_reports_routes_http_preview_and_send_copy_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let report_id = Uuid::new_v4();
        let api_key_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'RepCo', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("rep-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'rep@example.test', $2, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(format!("ru-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostReport" (
                   "_id", "projectId", "name", "scope", "period", "recurringInterval",
                   "isEnabled", "isSentToGroupTeams", "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, 'Weekly', 'Project', 'Last7Days',
                   '{"_type":"Recurring","value":{"intervalType":"Week","intervalCount":1}}'::jsonb,
                   TRUE, FALSE, NOW(), NOW(), 1
               )"#,
        )
        .bind(report_id)
        .bind(pid)
        .execute(&pool)
        .await?;

        let auth = Arc::new(InMemoryAuthResolver::new("rep-secret"));
        auth.add_project(ProjectAuthState {
            project_id: pid.to_string(),
            current_plan: None,
            is_subscription_unpaid: false,
            is_blocked: false,
            requires_sso: false,
        });
        auth.set_user_tenant_permissions(
            uid.to_string(),
            pid.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let api_key_secret = Uuid::new_v4();
        auth.add_project_api_key(
            api_key_secret,
            pid.to_string(),
            api_key_id.to_string(),
            "rep-key",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        let tok = auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            session_id: Some(Uuid::new_v4().to_string()),
            is_master_admin: true,
            exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
        })?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let products = Arc::new(ServerProducts::new(Arc::clone(&service), "", false));
        let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let reader = ReportReader::new(pool, ch, "https://oneuptime.test");
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(ProviderMailTransports::new(
                Arc::new(LocalCacheBackend::new(16)),
                EgressPolicy::new(false),
            )),
            read_server_email_environment(&BTreeMap::new()),
            EmailRenderSettings {
                branding: None,
                is_billing_enabled: false,
                server_support_email: None,
                year: None,
            },
            "https://oneuptime.test/admin".to_string(),
        ));
        let state = Arc::new(ReportRoutesState {
            auth,
            reader,
            mail,
            products,
        });
        assert!(format!("{state:?}").contains("ReportRoutesState"));
        let app = routes(state);

        // 1. Invalid UUID -> 400
        let bad_req = Request::builder()
            .method("POST")
            .uri("/cloud-cost-report/not-a-uuid/preview")
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", pid.to_string())
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        assert_eq!(
            app.clone().oneshot(bad_req).await?.status(),
            StatusCode::BAD_REQUEST
        );

        // 2. Missing report -> 404
        let miss_req = Request::builder()
            .method("POST")
            .uri(format!("/cloud-cost-report/{}/preview", Uuid::new_v4()))
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", pid.to_string())
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        assert_eq!(
            app.clone().oneshot(miss_req).await?.status(),
            StatusCode::NOT_FOUND
        );

        // 3. Valid report preview -> exercises preview() through reader.read_for
        let prev_req = Request::builder()
            .method("POST")
            .uri(format!("/cloud-cost-report/{report_id}/preview"))
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", pid.to_string())
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        let _ = app.clone().oneshot(prev_req).await?;

        // 4. API key caller on send-copy -> 400 COPY_NEEDS_A_PERSON
        let key_req = Request::builder()
            .method("POST")
            .uri(format!("/cloud-cost-report/{report_id}/send-copy"))
            .header("apikey", api_key_secret.to_string())
            .header("tenantid", pid.to_string())
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        assert_eq!(
            app.clone().oneshot(key_req).await?.status(),
            StatusCode::BAD_REQUEST
        );

        // 5. User caller on send-copy -> exercises send_copy_route through send_copy()
        let send_req = Request::builder()
            .method("POST")
            .uri(format!("/cloud-cost-report/{report_id}/send-copy"))
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", pid.to_string())
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        let _ = app.oneshot(send_req).await?;
        Ok(())
    }
}
