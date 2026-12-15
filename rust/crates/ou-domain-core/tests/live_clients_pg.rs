//! Live PostgreSQL + local HTTP server integration tests for `LiveControllerProber`
//! and `LiveCloudConnectionClient` wired automatically by
//! `CoreDomainState::with_refusing_providers` over `PgCoreStore` (`#14036`).

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    testing::fresh_pool, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::live_clients::{CLOUD_CONNECTION_READ_QUEUE, NETWORK_CONTROLLER_READ_QUEUE};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, CoreStore, LiveCloudConnectionClient,
    LiveControllerProber,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send_json(
    app: &Router,
    method: Method,
    uri: &str,
    jwt: &str,
    project_id: Uuid,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project_id.to_string());
    let req_body = if let Some(b) = body {
        builder = builder.header("content-type", "application/json");
        Body::from(b.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(req_body)?).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, val))
}

#[tokio::test]
async fn live_controller_prober_and_cloud_client_probe_http_and_enqueue_pg_jobs() -> TestResult {
    let (_pg_db, pool) = or_skip!(fresh_pool().await?);

    // Spawn a local mock Meraki & Cloud HTTP server on an ephemeral port.
    let mock_app = Router::new()
        .route(
            "/organizations",
            get(|headers: HeaderMap| async move {
                let key = headers
                    .get("x-cisco-meraki-api-key")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if key == "good-meraki-key" {
                    (
                        StatusCode::OK,
                        Json(json!([{ "id": "org-1", "name": "Acme" }, { "id": "org-2", "name": "Branch" }])),
                    )
                } else {
                    (StatusCode::UNAUTHORIZED, Json(json!({ "errors": ["Invalid API key"] })))
                }
            }),
        )
        .route(
            "/cloud-probe",
            get(|| async { (StatusCode::OK, Json(json!({ "ok": true }))) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });
    let base_url = format!("http://{addr}");

    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let cloud_conn_id = Uuid::new_v4();
    let ctrl_conn_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Live Clients Co', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("live-clients-{project_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version")
           VALUES ($1, 'owner@live-clients.test', 'Owner', $2, 1)"#,
    )
    .bind(owner_id)
    .bind(format!("owner-{owner_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets", "isEnabled", "version")
           VALUES ($1, $2, 'Prod AWS', 'aws', '{}', true, 1)"#,
    )
    .bind(cloud_conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("live-clients-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;

    // 1. Verify CoreDomainState::with_refusing_providers automatically wires live clients over PgCoreStore!
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let auto_state = CoreDomainState::with_refusing_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::clone(&store),
        Arc::clone(&cache),
        &EnvSource::new(),
    );

    // Calling read-now directly through the default auto-wired providers enqueues real PgJobQueue rows!
    let auto_app = build_router(Arc::new(auto_state));
    let (st, ctrl_read) = send_json(
        &auto_app,
        Method::POST,
        &format!("/api/network-controller-connection/{ctrl_conn_id}/read-now"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "controller read-now failed: {ctrl_read}"
    );
    assert_eq!(ctrl_read["queued"], true);
    assert!(ctrl_read["jobId"].is_i64());

    let (st, cloud_read) = send_json(
        &auto_app,
        Method::POST,
        &format!("/api/cloud-connection/{cloud_conn_id}/read-now"),
        &owner_jwt,
        project_id,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "cloud read-now failed: {cloud_read}");
    assert_eq!(cloud_read["queued"], true);
    assert!(cloud_read["jobId"].is_i64());

    // Confirm both jobs exist in PostgreSQL `ou_jobs` with the exact worker queue names!
    let jobs = sqlx::query(r#"SELECT "queue", "payload" FROM "ou_jobs" ORDER BY "id" ASC"#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(jobs.len(), 2);
    assert_eq!(
        jobs[0].try_get::<String, _>("queue")?,
        NETWORK_CONTROLLER_READ_QUEUE
    );
    assert_eq!(
        jobs[0].try_get::<Value, _>("payload")?["networkControllerConnectionId"],
        ctrl_conn_id.to_string()
    );
    assert_eq!(
        jobs[1].try_get::<String, _>("queue")?,
        CLOUD_CONNECTION_READ_QUEUE
    );
    assert_eq!(
        jobs[1].try_get::<Value, _>("payload")?["cloudConnectionId"],
        cloud_conn_id.to_string()
    );

    // 2. Verify live HTTP probing against our local mock server.
    let mut state = CoreDomainState::with_refusing_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        store,
        cache,
        &EnvSource::new(),
    );
    state.controller_prober = Arc::new(LiveControllerProber::with_meraki_base_url(
        pool.clone(),
        &base_url,
    ));
    state.cloud_client = Arc::new(
        LiveCloudConnectionClient::new(pool.clone())
            .with_probe_override_url(format!("{base_url}/cloud-probe")),
    );
    let mock_http_app = build_router(Arc::new(state));

    let (st, ok_meraki) = send_json(
        &mock_http_app,
        Method::POST,
        "/api/network-controller-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({ "secrets": { "apiKey": "good-meraki-key" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_meraki["status"], "ok");
    assert_eq!(ok_meraki["organizationCount"], 2);

    let (st, bad_meraki) = send_json(
        &mock_http_app,
        Method::POST,
        "/api/network-controller-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({ "secrets": { "apiKey": "wrong-key" } })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bad_meraki["status"], "fail");
    assert_eq!(bad_meraki["failureKind"], "auth");

    let (st, ok_cloud) = send_json(
        &mock_http_app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "aws",
            "config": { "roleArn": "arn:aws:iam::123456789012:role/OneUptimeReadOnly" },
            "secrets": {}
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_cloud["status"], "ok");

    let (st, bad_cloud) = send_json(
        &mock_http_app,
        Method::POST,
        "/api/cloud-connection/test",
        &owner_jwt,
        project_id,
        Some(json!({
            "provider": "aws",
            "config": { "roleArn": "not-an-arn" },
            "secrets": {}
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bad_cloud["status"], "fail");
    assert_eq!(bad_cloud["failureKind"], "settings");

    server_handle.abort();
    Ok(())
}
