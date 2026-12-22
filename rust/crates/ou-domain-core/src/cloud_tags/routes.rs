//! `CloudRequiredTagAPI`'s read (`POST /cloud-required-tag/coverage`, `{ cloudAccountId? }`):
//! how much of the accounts' spend and resources carry their required tags, the trend of both,
//! and the resources that lack one, the costliest first ([`super::coverage::read`]). Read as
//! the caller: only the accounts they may read are counted, and only the resources they may
//! read are named.

use super::coverage::{read, CoverageError, COVERAGE_ROUTE};
use crate::{assert_credentials_present, parse_json_object, DomainError};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use chrono::Utc;
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::PgService;
use ou_notifications::node_url::refused_value;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a request that names no project is told.
pub const NAMES_NO_PROJECT: &str =
    "This request names no project. Send the project's ID in the tenantid header.";

/// What the coverage route reads with.
#[derive(Clone)]
pub struct CoverageRoutesState {
    /// Who asks.
    pub auth: Arc<dyn AuthResolver>,
    /// The records, read as OneUptime.
    pub pool: PgPool,
    /// The records, read as the caller may read them.
    pub service: Arc<PgService>,
    /// The costs.
    pub clickhouse: Option<ClickHouseClient>,
}

impl std::fmt::Debug for CoverageRoutesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoverageRoutesState")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish_non_exhaustive()
    }
}

/// The coverage route, under `/api` as the server mounts it.
pub fn routes(state: Arc<CoverageRoutesState>) -> Router {
    Router::new()
        .route(COVERAGE_ROUTE, post(coverage))
        .with_state(state)
}

/// `ObjectID.validateUUID`: `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`.
fn account_id_of(body: &serde_json::Map<String, Value>) -> Result<Option<Uuid>, DomainError> {
    let Some(Value::String(raw)) = body.get("cloudAccountId") else {
        return Ok(None);
    };
    let id = ou_model_hooks::js::trim(raw);
    if id.is_empty() {
        return Ok(None);
    }
    let parts: Vec<&str> = id.split('-').collect();
    let is_uuid = parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, length)| {
            part.len() == length && part.chars().all(|c| c.is_ascii_hexdigit())
        });
    match Uuid::parse_str(id) {
        Ok(account) if is_uuid => Ok(Some(account)),
        _ => Err(DomainError::BadData(format!(
            "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
            refused_value(id)
        ))),
    }
}

fn refusal(error: CoverageError) -> DomainError {
    match error {
        CoverageError::Refused(refused) => DomainError::from(refused),
        other => {
            tracing::error!("Cloud tag coverage could not be read: {other}");
            DomainError::Internal(other.to_string())
        }
    }
}

async fn coverage(
    State(state): State<Arc<CoverageRoutesState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: query,
        headers,
        body: Some(payload.clone()),
    };
    let props = authenticate_request(state.auth.as_ref(), &input).await?;
    let project_id = props
        .normalized_tenant_id()
        .and_then(|tenant| Uuid::parse_str(&tenant).ok())
        .ok_or_else(|| DomainError::BadData(NAMES_NO_PROJECT.to_string()))?;
    // Every read below is as the caller: no one reads nothing.
    assert_credentials_present(&props)?;
    let cloud_account_id = account_id_of(&payload)?;
    let coverage = read(
        &state.pool,
        state.clickhouse.as_ref(),
        &state.service,
        project_id,
        cloud_account_id,
        &props,
        Utc::now(),
    )
    .await
    .map_err(refusal)?;
    Ok(Json(serde_json::to_value(coverage).map_err(|error| {
        DomainError::Internal(error.to_string())
    })?))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{DbError, PgServiceConfig, SqlxPgExecutor};
    use serde_json::{json, Map};
    use tower::ServiceExt;

    #[tokio::test]
    async fn cloud_tags_coverage_route_covers_uuid_validation_refusals_and_http_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let u = Uuid::new_v4();
        assert_eq!(account_id_of(&Map::new())?, None);
        assert_eq!(
            account_id_of(&Map::from_iter([("cloudAccountId".into(), json!("  "))]))?,
            None
        );
        assert_eq!(
            account_id_of(&Map::from_iter([(
                "cloudAccountId".into(),
                json!(u.to_string())
            )]))?,
            Some(u)
        );
        assert!(account_id_of(&Map::from_iter([(
            "cloudAccountId".into(),
            json!("not-a-uuid")
        )]))
        .is_err());
        assert!(matches!(
            refusal(CoverageError::Refused(DbError::NotAuthorized("no".into()))),
            DomainError::NotAuthorized(_)
        ));
        assert!(matches!(
            refusal(CoverageError::Costs(ou_db_ch::ClickHouseError::Io(
                std::io::Error::other("boom"),
            ))),
            DomainError::Internal(_)
        ));

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'TagCov', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("tc-{}", pid.simple()))
        .execute(&pool)
        .await?;

        let auth = Arc::new(InMemoryAuthResolver::new("tag-secret"));
        auth.add_project(ProjectAuthState {
            project_id: pid.to_string(),
            current_plan: None,
            is_subscription_unpaid: false,
            is_blocked: false,
            requires_sso: false,
        });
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
        let state = Arc::new(CoverageRoutesState {
            auth,
            pool,
            service,
            clickhouse: None,
        });
        assert!(format!("{state:?}").contains("CoverageRoutesState"));
        let app = routes(state);

        // Missing tenantid -> 400
        let req_no_t = Request::builder()
            .method("POST")
            .uri(COVERAGE_ROUTE)
            .header("authorization", format!("Bearer {tok}"))
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        assert_eq!(
            app.clone().oneshot(req_no_t).await?.status(),
            StatusCode::BAD_REQUEST
        );

        // Valid request -> 200
        let req_ok = Request::builder()
            .method("POST")
            .uri(COVERAGE_ROUTE)
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", pid.to_string())
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        assert_eq!(app.oneshot(req_ok).await?.status(), StatusCode::OK);
        Ok(())
    }
}
