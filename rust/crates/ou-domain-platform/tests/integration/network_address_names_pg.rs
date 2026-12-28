//! Address Names written through the generic CRUD API with the server's hooks, on a live
//! PostgreSQL: an address or subnet is kept as one spelling, a name as one line, and an address
//! is named once in a project, as Node's `NetworkAddressNameService` keeps them.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
    HEADER_PROJECT_ID,
};
use ou_db_pg::{
    PgHookRegistry, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::network_address_names::register_network_address_name_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

async fn ask(
    app: &axum::Router,
    jwt: &str,
    project: Uuid,
    method: Method,
    uri: &str,
    body: Value,
) -> Res<(StatusCode, Value)> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", format!("user-token={jwt}"))
        .header(HEADER_PROJECT_ID, project.to_string())
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

fn error_of(body: &Value) -> String {
    body["error"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| body.to_string())
}

#[tokio::test]
async fn an_address_is_named_once_in_one_spelling() -> Res<()> {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    let owner = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, 'Owner', $3, 1)"#)
        .bind(owner)
        .bind(format!("owner-{owner}@example.com"))
        .bind(format!("owner-{owner}"))
        .execute(&pool)
        .await?;
    let resolver = Arc::new(InMemoryAuthResolver::new("address-names-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        owner.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        owner.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: owner.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ou_model_hooks::ModelHookDeps::new())?;
    register_network_address_name_hooks(&mut hooks)?;
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: resolver,
        service_config: PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let create = |data: Value| {
        let (app, jwt) = (app.clone(), jwt.clone());
        async move {
            ask(
                &app,
                &jwt,
                project,
                Method::POST,
                "/api/network-address-name",
                json!({ "data": data }),
            )
            .await
        }
    };

    for (data, message) in [
        (json!({ "name": "Router" }), "Enter the IP address or subnet to name, like 10.0.0.5 or 10.18.167.0/24."),
        (
            json!({ "address": "router.lan", "name": "Router" }),
            "That is not an IP address or a subnet. Enter one address, like 10.0.0.5 or 2001:db8::5, or a subnet, like 10.18.167.0/24.",
        ),
        (json!({ "address": "10.0.0.1", "name": " \u{200b} " }), "Enter a name for the address."),
    ] {
        let (status, body) = create(data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(error_of(&body), message, "{data}");
    }

    let (status, created) =
        create(json!({ "address": " 10.18.167.35/24 ", "name": "  Store\n  LAN  " })).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = Uuid::parse_str(created["_id"].as_str().unwrap_or_default())?;
    let (address, name): (String, String) =
        sqlx::query_as(r#"SELECT "address", "name" FROM "NetworkAddressName" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        (address.as_str(), name.as_str()),
        ("10.18.167.0/24", "Store LAN")
    );

    // The same subnet written another way already has a name.
    let (status, body) = create(json!({ "address": "10.18.167.0/24", "name": "Again" })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        error_of(&body),
        "10.18.167.0/24 already has a name: Store LAN. Change that one instead."
    );

    let (status, other) = create(json!({ "address": "2001:DB8::5", "name": "Printer" })).await?;
    assert_eq!(status, StatusCode::OK, "{other}");
    let other = other["_id"].as_str().unwrap_or_default().to_string();
    let saved: String =
        sqlx::query_scalar(r#"SELECT "address" FROM "NetworkAddressName" WHERE "_id" = $1"#)
            .bind(Uuid::parse_str(&other)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(saved, "2001:db8::5");
    let (status, body) = ask(
        &app,
        &jwt,
        project,
        Method::PUT,
        &format!("/api/network-address-name/{other}"),
        json!({ "data": { "address": "10.18.167.7/24" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        error_of(&body),
        "10.18.167.0/24 already has a name: Store LAN. Change that one instead."
    );
    Ok(())
}
