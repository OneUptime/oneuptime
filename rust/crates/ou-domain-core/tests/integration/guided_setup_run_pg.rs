//! A person's guided setup run is kept in `GuidedSetupRun` and read back,
//! changed name by name and forgotten through `/api/guided-setup-run/:setup`
//! (#14411), as Node's `GuidedSetupRunAPI` did, on a live PostgreSQL.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::Row as _;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    jwt: Option<&str>,
    project_id: Uuid,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(HEADER_PROJECT_ID, project_id.to_string());
    if let Some(jwt) = jwt {
        request = request.header("cookie", format!("user-token={jwt}"));
    }
    let body = match body {
        Some(payload) => {
            request = request.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&payload)?)
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(request.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

/// The rows the project's people have, as `(userId, setup, values, revision)`.
async fn rows(
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> Result<Vec<(Uuid, String, Value, i32)>, Box<dyn std::error::Error>> {
    let found = sqlx::query(
        r#"SELECT "userId", "setup", "values", "revision" FROM "GuidedSetupRun"
           WHERE "projectId" = $1 ORDER BY "setup", "userId""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let mut rows = Vec::new();
    for row in found {
        rows.push((
            row.try_get("userId")?,
            row.try_get("setup")?,
            row.try_get::<Option<Value>, _>("values")?
                .unwrap_or(Value::Null),
            row.try_get("revision")?,
        ));
    }
    Ok(rows)
}

#[tokio::test]
async fn a_guided_setup_run_is_kept_changed_and_forgotten_per_person() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let project_id = Uuid::new_v4();
    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();
    let outsider = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Setup Proj', 'setup-proj', 1, now(), now())"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (id, email) in [
        (alice, "alice@setup.test"),
        (bob, "bob@setup.test"),
        (outsider, "outsider@setup.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $2, $3, 1, now(), now())"#,
        )
        .bind(id)
        .bind(email)
        .bind(format!("user-{id}"))
        .execute(&pool)
        .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new("guided-setup-run-pg-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for id in [alice, bob] {
        resolver.set_user_global_permissions(
            id.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            id.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("ProjectMember")],
            },
            Vec::new(),
        );
    }
    let jwt = |id: Uuid| {
        resolver.sign_user_jwt(&UserSessionClaims {
            user_id: id.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })
    };
    let (alice_jwt, bob_jwt, outsider_jwt) = (jwt(alice)?, jwt(bob)?, jwt(outsider)?);
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver.clone(),
        Arc::new(PgCoreStore::new(pool.clone())),
    ));
    let app = build_router(state);
    let on_call = "/api/guided-setup-run/on_call";

    // Nobody has a run yet.
    let (status, body) = send(
        &app,
        Method::GET,
        on_call,
        Some(&alice_jwt),
        project_id,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "setup": "on_call", "run": null }));

    // A change is kept, for her alone.
    let (status, body) = send(
        &app,
        Method::POST,
        on_call,
        Some(&alice_jwt),
        project_id,
        Some(json!({
            "values": { "teamName": "SRE", "invited": true },
            "resources": { "policy": { "status": "created", "recordId": "abc", "name": "Primary" } },
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["setup"], "on_call");
    assert_eq!(
        body["run"]["values"],
        json!({ "invited": true, "teamName": "SRE" })
    );
    assert_eq!(body["run"]["revision"], 1);
    assert_eq!(body["run"]["resources"]["policy"]["status"], "created");
    assert_eq!(body["run"]["resources"]["policy"]["recordId"], "abc");
    assert_eq!(body["run"]["resources"]["policy"]["name"], "Primary");
    let stamped = body["run"]["resources"]["policy"]["at"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(stamped.ends_with('Z') && stamped.len() == 24, "{stamped}");
    assert!(body["run"]["updatedAt"]
        .as_str()
        .is_some_and(|at| at.ends_with('Z')));
    assert_eq!(
        rows(&pool, project_id).await?,
        vec![(
            alice,
            "on_call".to_string(),
            json!({ "invited": true, "teamName": "SRE" }),
            1
        )]
    );

    // Read back, from another device.
    let (status, again) = send(
        &app,
        Method::GET,
        on_call,
        Some(&alice_jwt),
        project_id,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again, body);

    // Someone else in the project has a run of their own.
    let (_, theirs) = send(&app, Method::GET, on_call, Some(&bob_jwt), project_id, None).await?;
    assert_eq!(theirs["run"], Value::Null);

    // A change is merged name by name; a null drops a name.
    let (status, body) = send(
        &app,
        Method::POST,
        on_call,
        Some(&alice_jwt),
        project_id,
        Some(json!({ "values": { "invited": null, "schedule": "weekly" } })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["run"]["values"],
        json!({ "schedule": "weekly", "teamName": "SRE" })
    );
    assert_eq!(body["run"]["resources"]["policy"]["recordId"], "abc");
    assert_eq!(body["run"]["revision"], 2);

    // An empty change answers the run as it is.
    let (status, same) = send(
        &app,
        Method::POST,
        on_call,
        Some(&alice_jwt),
        project_id,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{same}");
    assert_eq!(same["run"]["revision"], 2);

    // What a run does not keep is refused, and nothing changes.
    let (status, refused) = send(
        &app,
        Method::POST,
        on_call,
        Some(&alice_jwt),
        project_id,
        Some(json!({ "values": { "count": 3 } })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        "The guided setup's value \"count\" must be text, true or null."
    );
    let many: serde_json::Map<String, Value> = (0..50)
        .map(|i| (format!("v{i}"), Value::Bool(true)))
        .collect();
    let (status, refused) = send(
        &app,
        Method::POST,
        on_call,
        Some(&alice_jwt),
        project_id,
        Some(json!({ "values": many })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        "A guided setup's run keeps at most 50 values."
    );
    assert_eq!(rows(&pool, project_id).await?[0].3, 2);

    // A setup that does not exist, and somebody outside the project.
    let (status, refused) = send(
        &app,
        Method::GET,
        "/api/guided-setup-run/space_station",
        Some(&alice_jwt),
        project_id,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        "There is no guided setup by that name. Open the setup from Home or its product's page."
    );
    let (status, refused) = send(
        &app,
        Method::GET,
        on_call,
        Some(&outsider_jwt),
        project_id,
        None,
    )
    .await?;
    assert!(status.is_client_error(), "{status} {refused}");
    let (status, refused) = send(&app, Method::GET, on_call, None, project_id, None).await?;
    assert!(status.is_client_error(), "{status} {refused}");

    // A change that leaves nothing deletes the run.
    send(
        &app,
        Method::POST,
        "/api/guided-setup-run/telemetry",
        Some(&bob_jwt),
        project_id,
        Some(json!({ "values": { "service": "api" } })),
    )
    .await?;
    let (status, emptied) = send(
        &app,
        Method::POST,
        "/api/guided-setup-run/telemetry",
        Some(&bob_jwt),
        project_id,
        Some(json!({ "values": { "service": "" } })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{emptied}");
    assert_eq!(emptied, json!({ "setup": "telemetry", "run": null }));

    // Forgetting deletes the run; the next starts afresh at revision 1.
    let (status, forgotten) = send(
        &app,
        Method::POST,
        "/api/guided-setup-run/on_call/forget",
        Some(&alice_jwt),
        project_id,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{forgotten}");
    assert_eq!(forgotten, json!({ "setup": "on_call", "run": null }));
    assert!(rows(&pool, project_id).await?.is_empty());
    let (_, fresh) = send(
        &app,
        Method::POST,
        on_call,
        Some(&alice_jwt),
        project_id,
        Some(json!({ "values": { "teamName": "Ops" } })),
    )
    .await?;
    assert_eq!(fresh["run"]["revision"], 1);
    assert_eq!(fresh["run"]["resources"], json!({}));
    Ok(())
}
