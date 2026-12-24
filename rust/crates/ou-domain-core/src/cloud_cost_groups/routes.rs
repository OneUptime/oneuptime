//! `POST /cloud-cost-view/:viewId/make-groups` (`CloudCostViewAPI.makeGroups`): for a view made
//! per tag value or owner team, the groups it is missing, those that a person deleted too, made
//! now rather than at the hourly job. They are written as the server, so only for whoever may
//! create a group, and not while the server has Cloud switched off.

use super::sync::{DeletedGroups, GroupMaker};
use crate::{
    assert_authenticated_project_principal, assert_credential_can_write, assert_tenant_scoped,
    parse_json_object, DomainError,
};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use chrono::Utc;
use ou_analytics_api::cloud_cost::allocation::read::VIEW_NOT_FOUND;
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::table_permission::{assert_can_operate_on_table, ModelPermissions};
use ou_db_pg::{DatabaseRequestType, PgService};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a caller who may not create a group is told.
pub const MAY_NOT_MAKE_GROUPS: &str =
    "You need a role that may create cloud resources to make a view's groups.";

/// What the route reads and writes with.
#[derive(Clone)]
pub struct CostGroupRoutesState {
    /// Who asks.
    pub auth: Arc<dyn AuthResolver>,
    /// The records, with their hooks: the groups are written through it.
    pub service: Arc<PgService>,
    /// The views, the groups and the teams.
    pub pool: PgPool,
    /// The costs a tag's values are read from.
    pub clickhouse: Option<ClickHouseClient>,
    /// Whether Cloud is on.
    pub products: Arc<ServerProducts>,
}

impl std::fmt::Debug for CostGroupRoutesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CostGroupRoutesState")
            .finish_non_exhaustive()
    }
}

/// The route, under `/api` as the server mounts it.
pub fn routes(state: Arc<CostGroupRoutesState>) -> Router {
    Router::new()
        .route("/cloud-cost-view/{id}/make-groups", post(make_groups))
        .with_state(state)
}

async fn make_groups(
    State(state): State<Arc<CostGroupRoutesState>>,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: query,
        headers,
        body: Some(parse_json_object(&body)?),
    };
    let props = authenticate_request(state.auth.as_ref(), &input).await?;
    state
        .products
        .assert_product_is_on(ProductKey::Cloud)
        .await?;
    let project_id = assert_tenant_scoped(&props)?;
    if !props.is_master_admin {
        assert_authenticated_project_principal(&props, &project_id)?;
    }
    assert_credential_can_write(&props)?;
    let groups = find_pg_table("CloudCostGroup").ok_or_else(|| {
        DomainError::Internal("CloudCostGroup missing from Schema-IR".to_string())
    })?;
    assert_can_operate_on_table(
        &ModelPermissions::for_table(groups),
        &props,
        DatabaseRequestType::Create,
        MAY_NOT_MAKE_GROUPS,
    )?;
    let view_id = Uuid::parse_str(id.trim())
        .map_err(|_| DomainError::BadData("The cost view's ID is not valid.".to_string()))?;

    // The view, as the person asking may read it.
    let views = find_pg_table("CloudCostView")
        .ok_or_else(|| DomainError::Internal("CloudCostView missing from Schema-IR".to_string()))?;
    let query = Map::from_iter([
        ("_id".to_string(), json!(view_id.to_string())),
        ("projectId".to_string(), json!(project_id)),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = state
        .service
        .find_by(views, query, Some(&select), None, 0, 1, &props, false)
        .await?;
    if found.rows.is_empty() {
        return Err(DomainError::NotFound(VIEW_NOT_FOUND.to_string()));
    }
    let mut maker = GroupMaker::new(
        state.service.as_ref(),
        &state.pool,
        state.clickhouse.as_ref(),
        Utc::now(),
    );
    let made = maker.make_for_view(view_id, DeletedGroups::AreMadeAgain);
    let made = made.await.map_err(|error| {
        DomainError::Internal(format!(
            "Cost view {view_id}'s groups could not be made: {error}"
        ))
    })?;
    Ok(Json(json!({ "made": made })))
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use tower::ServiceExt;

    #[tokio::test]
    async fn cloud_cost_groups_route_covers_validation_not_found_and_make_groups(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let view_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'CGRoute', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("cgr-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostView" (
                   "_id", "projectId", "name", "grouping",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'TeamView', 'OwnerTeam', NOW(), NOW(), 1)"#,
        )
        .bind(view_id)
        .bind(pid)
        .execute(&pool)
        .await?;

        let auth = Arc::new(InMemoryAuthResolver::new("cg-secret"));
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
        let products = Arc::new(ServerProducts::new(Arc::clone(&service), "", false));
        let state = Arc::new(CostGroupRoutesState {
            auth,
            service,
            pool,
            clickhouse: None,
            products,
        });
        assert!(format!("{state:?}").contains("CostGroupRoutesState"));
        let app = routes(state);

        let call = |id: &str| {
            let app = app.clone();
            let tok = tok.clone();
            let pid_s = pid.to_string();
            let path = format!("/cloud-cost-view/{id}/make-groups");
            async move {
                let req = Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("authorization", format!("Bearer {tok}"))
                    .header("tenantid", pid_s)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))?;
                Ok::<StatusCode, Box<dyn std::error::Error>>(app.oneshot(req).await?.status())
            }
        };

        assert_eq!(call("not-a-uuid").await?, StatusCode::BAD_REQUEST);
        assert_eq!(
            call(&Uuid::new_v4().to_string()).await?,
            StatusCode::NOT_FOUND
        );
        assert_eq!(call(&view_id.to_string()).await?, StatusCode::OK);
        Ok(())
    }
}
