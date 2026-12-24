//! Two customers save the same setting over the one connection the server has to PostgreSQL: a
//! number one of them leaves empty is no reason to refuse the number the other one sends. A
//! connection keeps each statement with the types it first ran with (`OU_TEST_PG_URL`; skipped
//! without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use axum::body::Body;
use axum::Router;
use http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Somebody signed in who owns a project of their own.
struct Customer {
    project: String,
    token: String,
}

fn customer(resolver: &InMemoryAuthResolver) -> TestResult<Customer> {
    let (user, project) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    resolver.add_project(ProjectAuthState {
        project_id: project.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        &user,
        UserGlobalAccessPermission {
            project_ids: vec![project.clone()],
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        },
    );
    resolver.set_user_tenant_permissions(
        &user,
        &project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user,
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(Customer { project, token })
}

async fn ask(
    app: &Router,
    customer: &Customer,
    method: Method,
    path: &str,
    data: Value,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/on-call-duty-policy{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {}", customer.token))
        .header("tenantid", &customer.project)
        .body(Body::from(serde_json::to_vec(&json!({ "data": data }))?))?;
    let answer = app.clone().oneshot(request).await?;
    let status = answer.status();
    let bytes = answer.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn a_number_is_saved_after_another_customer_left_it_empty() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let resolver = InMemoryAuthResolver::new("numbers-left-empty-secret");
    let (first, second) = (customer(&resolver)?, customer(&resolver)?);
    for Customer { project, .. } in [&first, &second] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, $1, $1)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
    }
    let one_connection = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(pool.connect_options().as_ref().clone())
        .await?;
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(one_connection, None)),
        auth_resolver: Arc::new(resolver),
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let stored = |id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Option<i32>>(
                r#"SELECT "acknowledgementTimeoutInMinutes" FROM "OnCallDutyPolicy" WHERE "_id" = $1::uuid"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };

    // Each makes a policy: empty for the first, a number for the second.
    let mut policies = Vec::new();
    for (customer, minutes) in [(&first, None), (&second, Some(30))] {
        let made = json!({ "name": "Page", "acknowledgementTimeoutInMinutes": minutes });
        let (status, answer) = ask(&app, customer, Method::POST, "", made).await?;
        assert_eq!(status, StatusCode::OK, "{minutes:?} {answer}");
        let id = answer["_id"].as_str().ok_or("no id")?.to_string();
        assert_eq!(stored(id.clone()).await?, minutes);
        policies.push(id);
    }
    // And saves it: empty for the first, then numbers and empty for both.
    let saves = [
        (0, None),
        (1, Some(45)),
        (0, Some(10)),
        (1, None),
        (0, None),
    ];
    for (index, minutes) in saves {
        let customer = if index == 0 { &first } else { &second };
        let id = &policies[index];
        let change = json!({ "acknowledgementTimeoutInMinutes": minutes });
        let (status, answer) = ask(&app, customer, Method::PUT, &format!("/{id}"), change).await?;
        assert_eq!(status, StatusCode::OK, "{minutes:?} {answer}");
        assert_eq!(stored(id.clone()).await?, minutes);
    }
    Ok(())
}
