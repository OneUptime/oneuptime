//! Code's routes that connect GitLab, Forgejo, Gitea and Git repositories
//! (`/api/code-repository-connection/*`, Node's `CodeRepositoryConnectionAPI`) over live
//! PostgreSQL and a GitLab on this machine: who may connect (what connecting GitHub asks),
//! the plan and the Code switch, and what is written - the token kept, never answered with.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Path;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::code_connect::{
    build_code_connection_router, CodeConnectionApiState, CODE_CONNECT_PERMISSION_MESSAGE,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ: &str = "c0de0000-0000-4000-8000-0000000000e1";
const OWNER: &str = "c0de0000-0000-4000-8000-0000000000e2";
const VIEWER: &str = "c0de0000-0000-4000-8000-0000000000e3";
const OUTSIDER: &str = "c0de0000-0000-4000-8000-0000000000e4";
/// Adds code repositories with one label.
const LABELLED: &str = "c0de0000-0000-4000-8000-0000000000e5";
const LABEL: &str = "c0de0000-0000-4000-8000-0000000000f1";
const SECRET: &str = "code-connect-routes-secret";

/// The token the GitLab here takes, built when the test runs.
fn gitlab_token() -> String {
    ["glpat", "route", "token", "7777"].join("-")
}

/// A GitLab that knows one account and one project, to the one token.
async fn serve_gitlab() -> Result<String, Box<dyn std::error::Error>> {
    async fn user(headers: HeaderMap) -> axum::response::Response {
        if !is_token(&headers) {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"message": "401 Unauthorized"})),
            )
                .into_response();
        }
        axum::Json(json!({"id": 9, "username": "oneuptime-bot", "name": "OneUptime Bot"}))
            .into_response()
    }
    async fn project(headers: HeaderMap, Path(id): Path<String>) -> axum::response::Response {
        if !is_token(&headers) || id != "101" {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"message": "404 Not Found"})),
            )
                .into_response();
        }
        let host = headers
            .get("host")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        axum::Json(json!({
            "id": 101,
            "path": "api",
            "path_with_namespace": "acme/api",
            "namespace": {"full_path": "acme"},
            "web_url": format!("http://{host}/acme/api"),
            "http_url_to_repo": format!("http://{host}/acme/api.git"),
            "visibility": "private",
            "default_branch": "main",
            "archived": false,
            "permissions": {"project_access": {"access_level": 40}},
        }))
        .into_response()
    }
    fn is_token(headers: &HeaderMap) -> bool {
        headers
            .get("private-token")
            .and_then(|value| value.to_str().ok())
            == Some(gitlab_token().as_str())
    }
    let router = Router::new()
        .route("/api/v4/user", get(user))
        .route("/api/v4/projects/{id}", get(project));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(format!("http://{address}"))
}

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    owner: String,
    viewer: String,
    outsider: String,
    labelled: String,
}

/// The routes, for a project on `plan` (billing on when there is one), with the products
/// `SERVER_PRODUCTS` keeps on.
async fn harness(
    plan: Option<PlanType>,
    server_products: &str,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada@example.com', 'ada-connect', 1, now(), now()),
                  ('{VIEWER}', NULL, 'viewer@example.com', 'viewer-connect', 1, now(), now()),
                  ('{OUTSIDER}', 'Out Sider', 'out@example.com', 'out-connect', 1, now(), now()),
                  ('{LABELLED}', 'Lee Labels', 'lee@example.com', 'lee-connect', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Connect Co', 'connect-co', 1, now(), now());
           INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt",
                  "updatedAt")
           VALUES ('{LABEL}', '{PROJ}', 'Payments', 'payments-connect', '#111111', 1, now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ["code", "connect", "routes"].join("-"),
            ..PgServiceConfig::default()
        },
    ));
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(plan.unwrap_or(PlanType::Enterprise)),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (user, permission) in [
        (OWNER, Some(UserPermission::allow("ProjectOwner"))),
        (VIEWER, Some(UserPermission::allow("Viewer"))),
        (OUTSIDER, None),
        (
            LABELLED,
            Some(UserPermission::allow("CreateCodeRepository").with_labels([LABEL])),
        ),
    ] {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: permission
                    .as_ref()
                    .map(|_| vec![PROJ.to_string()])
                    .unwrap_or_default(),
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        if let Some(permission) = permission {
            auth.set_user_tenant_permissions(
                user,
                PROJ,
                UserTenantAccessPermission {
                    permissions: vec![permission],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
        }
    }
    let token = |user: &str| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let state = CodeConnectionApiState::new(
        auth.clone(),
        Arc::clone(&service),
        Arc::new(UnguardedTransportForTests),
        true,
        ServerProducts::new(Arc::clone(&service), server_products, false),
        plan.is_some(),
    );
    Ok(Some(Harness {
        owner: token(OWNER)?,
        viewer: token(VIEWER)?,
        outsider: token(OUTSIDER)?,
        labelled: token(LABELLED)?,
        _db: db,
        pool,
        app: Router::new().nest("/api", build_code_connection_router(Arc::new(state))),
    }))
}

impl Harness {
    async fn post(
        &self,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/code-repository-connection{path}"))
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_string()))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    async fn count(&self, table: &str) -> Result<i64, Box<dyn std::error::Error>> {
        let sql = format!(r#"SELECT count(*) FROM "{table}" WHERE "projectId" = $1"#);
        let (count,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(uuid::Uuid::parse_str(PROJ)?)
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }
}

#[tokio::test]
async fn a_project_owner_connects_gitlab_repositories_and_the_token_is_never_answered_with(
) -> TestResult {
    let Some(h) = harness(None, "").await? else {
        return Ok(());
    };
    let base = serve_gitlab().await?;
    let owner = Some(h.owner.as_str());

    let (status, body) = h.post("/list", owner, json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({"connections": []})));

    let source = json!({"provider": "GitLab", "hostUrl": base, "token": gitlab_token()});
    let mut connect = source.clone();
    connect["repositoryIds"] = json!(["101", 7]);
    let (status, body) = h.post("/connect", owner, connect).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["imported"], json!(1));
    assert_eq!(body["skipped"], json!(0));
    assert_eq!(h.count("CodeRepository").await?, 1);
    assert_eq!(h.count("CodeRepositoryConnection").await?, 1);

    let (status, body) = h.post("/list", owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    let connection = &body["connections"][0];
    assert_eq!(connection["provider"], json!("GitLab"));
    assert_eq!(connection["repositoryCount"], json!(1));
    assert_eq!(connection["credentialHint"], json!("7777"));
    assert!(!body.to_string().contains(&gitlab_token()));

    // Its token replaced, by its id in the path.
    let id = connection["id"].as_str().unwrap_or_default().to_string();
    let (status, body) = h
        .post(
            &format!("/{id}/token"),
            owner,
            json!({"token": gitlab_token()}),
        )
        .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({"accountLogin": "oneuptime-bot", "credentialHint": "7777"})
        )
    );
    let (status, body) = h
        .post(
            "/c0de0000-0000-4000-8000-00000000ffff/token",
            owner,
            json!({"token": gitlab_token()}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["error"],
        json!("That connection is not one of this project's.")
    );

    // What the request lacks is said, as Node says it.
    let (status, body) = h.post("/connect", owner, source).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        json!("Pick at least one repository to connect.")
    );
    let (status, body) = h
        .post("/repositories", owner, json!({"provider": "GitHub"}))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        json!("Pick where the repositories are: GitLab, or Forgejo and Gitea.")
    );
    // A token the server refuses is said in its words.
    let (status, body) = h
        .post(
            "/repositories",
            owner,
            json!({"provider": "GitLab", "hostUrl": base, "token": "glpat-wrong-0000"}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        json!("GitLab refused the access token. It may have expired or been revoked: create a new token and use it instead.")
    );
    Ok(())
}

#[tokio::test]
async fn only_someone_who_may_add_code_repositories_connects_one() -> TestResult {
    let Some(h) = harness(None, "").await? else {
        return Ok(());
    };
    let request =
        json!({"url": "https://git.example.com/team/app.git", "password": "secret-password-1"});
    for token in [h.viewer.as_str(), h.outsider.as_str()] {
        for path in ["/list", "/connect-git", "/repositories"] {
            let (status, body) = h.post(path, Some(token), request.clone()).await?;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
            assert_eq!(
                body["error"],
                json!(CODE_CONNECT_PERMISSION_MESSAGE),
                "{path}"
            );
        }
    }
    let (status, _) = h.post("/list", None, json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(h.count("CodeRepositoryConnection").await?, 0);
    Ok(())
}

/// What is connected carries no label, and the project's repositories share a connection: a
/// permission to add repositories with one label reaches neither, as an ordinary create refuses a
/// repository without the label.
#[tokio::test]
async fn a_permission_limited_to_a_label_connects_nothing() -> TestResult {
    let Some(h) = harness(None, "").await? else {
        return Ok(());
    };
    let base = serve_gitlab().await?;
    let gitlab = json!({
        "provider": "GitLab",
        "hostUrl": base,
        "token": gitlab_token(),
        "repositoryIds": ["101"],
    });
    let (status, body) = h.post("/connect", Some(&h.owner), gitlab.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, listed) = h.post("/list", Some(&h.owner), json!({})).await?;
    let connection = listed["connections"][0]["id"]
        .as_str()
        .ok_or("the owner's connection")?
        .to_string();
    sqlx::query(r#"DELETE FROM "CodeRepository" WHERE "projectId" = $1"#)
        .bind(uuid::Uuid::parse_str(PROJ)?)
        .execute(&h.pool)
        .await?;

    let git = json!({
        "url": "https://git.example.com/team/app.git",
        "username": "team",
        "password": "secret-password-1",
        "connectWithoutCheck": true,
    });
    let another_token = format!("/{connection}/token");
    for (path, request) in [
        ("/connect", gitlab.clone()),
        ("/connect-git", git),
        ("/repositories", gitlab),
        ("/list", json!({})),
        (another_token.as_str(), json!({ "token": gitlab_token() })),
    ] {
        let (status, body) = h.post(path, Some(&h.labelled), request).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
        assert_eq!(
            body["error"],
            json!("Repository connections are shared by the whole project, and your permission covers only code repositories with certain labels. Someone whose permission covers every code repository can add or change connections."),
            "{path}"
        );
    }
    assert_eq!(h.count("CodeRepository").await?, 0);
    assert_eq!(h.count("CodeRepositoryConnection").await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_project_below_the_plan_code_repositories_are_sold_on_is_told_which_it_takes(
) -> TestResult {
    let Some(h) = harness(Some(PlanType::Free), "").await? else {
        return Ok(());
    };
    let (status, body) = h.post("/list", Some(&h.owner), json!({})).await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED, "{body}");
    assert_eq!(
        body["error"],
        json!(ou_db_pg::plan_required_message(PlanType::Growth))
    );
    Ok(())
}

#[tokio::test]
async fn while_code_is_switched_off_nothing_is_connected_and_the_connections_still_read(
) -> TestResult {
    let Some(h) = harness(None, "monitors").await? else {
        return Ok(());
    };
    let owner = Some(h.owner.as_str());
    for path in [
        "/connect",
        "/connect-git",
        "/c0de0000-0000-4000-8000-00000000ffff/token",
    ] {
        let (status, body) = h.post(path, owner, json!({})).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
        assert!(
            body["error"].as_str().unwrap_or_default().contains("Code"),
            "{path}: {body}"
        );
    }
    // Refused before who is asking is: the same for someone outside the project.
    let (status, _) = h.post("/connect", Some(&h.outsider), json!({})).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = h.post("/list", owner, json!({})).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({"connections": []})));
    Ok(())
}
