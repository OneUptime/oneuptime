use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

use super::{
    assert_may_start, assert_on_plan, build_code_connection_router, read_page,
    CodeConnectionApiState,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StubCodeTransport;

#[async_trait]
impl CodeHostTransport for StubCodeTransport {
    async fn send(
        &self,
        _req: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        Ok(CodeHostHttpResponse::new(
            200,
            "[]".to_string(),
            BTreeMap::new(),
        ))
    }
}

#[test]
fn code_connect_access_plan_and_page_helpers_cover_all_branches() {
    assert_eq!(read_page(None), 1);
    assert_eq!(read_page(Some(&json!("x"))), 1);
    assert_eq!(read_page(Some(&json!(0))), 1);
    assert_eq!(read_page(Some(&json!(5.8))), 5);
    assert_eq!(read_page(Some(&json!(500))), 100);

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();

    // Anonymous -> NotAuthenticated
    let anon = InteractionProps::default();
    assert!(assert_may_start(&anon, false).is_err());

    // Signed-in without tenant -> BadData
    let no_tenant = InteractionProps::for_user(user_id.to_string(), None::<String>);
    assert!(assert_may_start(&no_tenant, false).is_err());

    // API key user -> NotAuthorized
    let mut api_user =
        InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    api_user.user_type = UserType::Api;
    assert!(assert_may_start(&api_user, false).is_err());

    // Member with read-only credential -> NotAuthorized
    let mut member = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    member.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let mut ro = member.clone();
    ro.is_read_only_credential = true;
    assert!(assert_may_start(&ro, false).is_err());

    // Plan checks when billing_enabled = true: None plan, unpaid, Free, Growth
    assert!(assert_on_plan(&member, true, PlanType::Growth).is_err());
    let mut unpaid = member.clone();
    unpaid.current_plan = Some(PlanType::Growth);
    unpaid.is_subscription_unpaid = true;
    assert!(assert_on_plan(&unpaid, true, PlanType::Growth).is_err());
    let mut free = member.clone();
    free.current_plan = Some(PlanType::Free);
    assert!(assert_on_plan(&free, true, PlanType::Growth).is_err());
    let mut growth = member.clone();
    growth.current_plan = Some(PlanType::Growth);
    assert!(assert_on_plan(&growth, true, PlanType::Growth).is_ok());
    assert!(assert_may_start(&growth, true).is_ok());

    // Missing create permission -> NotAuthorized
    let mut viewer = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    viewer.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ReadProjectMonitor".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    assert!(assert_may_start(&viewer, false).is_err());
}

/// Connecting a repository asks what adding one by hand asks (#18827): Code's own levels and a
/// custom role's permission do, no other product's role does.
#[test]
fn whoever_may_add_a_code_repository_connects_one() {
    let project_id = Uuid::new_v4().to_string();
    let holding = |permission: &str| {
        let mut props =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(project_id.clone()));
        props.user_tenant_access_permission.insert(
            project_id.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    };
    for role in [
        "ProjectMember",
        "SettingsMember",
        "CodeAdmin",
        "CodeMember",
        "CreateCodeRepository",
    ] {
        assert!(assert_may_start(&holding(role), false).is_ok(), "{role}");
    }
    for role in ["Viewer", "CodeViewer", "EditCodeRepository", "NetworkAdmin"] {
        assert!(assert_may_start(&holding(role), false).is_err(), "{role}");
    }
}

#[tokio::test]
async fn code_connection_router_covers_guarded_state_product_off_and_routes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'CC', $2)"#,
    )
    .bind(project_id)
    .bind(format!("cc-{suffix}"))
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::new("test-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;

    let guarded = CodeConnectionApiState::guarded(
        resolver.clone(),
        db.clone(),
        true,
        ServerProducts::new(db.clone(), "", false),
        false,
    );
    assert!(format!("{guarded:?}").contains("CodeConnectionApiState"));

    let state = Arc::new(CodeConnectionApiState::new(
        resolver.clone(),
        db.clone(),
        Arc::new(StubCodeTransport),
        true,
        ServerProducts::new(db.clone(), "", false),
        false,
    ));
    let app = build_code_connection_router(state);

    // 1. List connections -> 200 OK with empty array
    let req = Request::builder()
        .method("POST")
        .uri("/code-repository-connection/list")
        .header("authorization", format!("Bearer {token}"))
        .header("tenantid", project_id.to_string())
        .header("x-request-id", "req-12345678")
        .body(Body::from("{}"))?;
    let resp = app.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. Connect with missing repositoryIds -> 400
    let req_connect = Request::builder()
        .method("POST")
        .uri("/code-repository-connection/connect")
        .header("authorization", format!("Bearer {token}"))
        .header("tenantid", project_id.to_string())
        .body(Body::from(
            json!({ "provider": "GitLab", "hostUrl": "https://gl.test", "accessToken": "tok" })
                .to_string(),
        ))?;
    let resp_connect = app.clone().oneshot(req_connect).await?;
    assert_eq!(resp_connect.status(), StatusCode::BAD_REQUEST);

    // 3. Repositories / connect-git / replace-token error paths exercise route handlers cleanly
    for (uri, body) in [
        ("/code-repository-connection/repositories", "{}"),
        ("/code-repository-connection/connect-git", "{}"),
        (
            "/code-repository-connection/00000000-0000-0000-0000-000000000001/token",
            "{}",
        ),
    ] {
        let req = Request::builder()
            .method("POST")
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("tenantid", project_id.to_string())
            .body(Body::from(body))?;
        let resp = app.clone().oneshot(req).await?;
        assert!(
            resp.status().is_client_error(),
            "uri={uri} status={}",
            resp.status()
        );
    }

    // 4. Product switched off blocks Change routes
    let state_off = Arc::new(CodeConnectionApiState::new(
        resolver,
        db.clone(),
        Arc::new(StubCodeTransport),
        true,
        ServerProducts::new(db, "status-pages", false),
        false,
    ));
    let app_off = build_code_connection_router(state_off);
    let req_off = Request::builder()
        .method("POST")
        .uri("/code-repository-connection/connect-git")
        .header("authorization", format!("Bearer {token}"))
        .header("tenantid", project_id.to_string())
        .body(Body::from("{}"))?;
    let resp_off = app_off.oneshot(req_off).await?;
    assert!(resp_off.status().is_client_error());
    Ok(())
}
