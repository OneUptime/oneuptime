//! OneUptime Health's live dashboards and its query console on the Community Edition: each says
//! that the Enterprise Edition has it, to who may open it there and to nobody else (#18002).

use std::sync::Arc;

use crate::support::{cluster_key_gate, seed_master_admin, send, TestResult};
use axum::body::Body;
use axum::http::{Method, Request};
use chrono::{Duration, Utc};
use ou_admin::{
    build_admin_router, enterprise_dashboards, AdminServices, AdminSettings, AdminState,
};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_db_pg::enterprise_features::COMMUNITY_EDITION_MESSAGE;
use serde_json::Value;
use uuid::Uuid;

/// Read with a session, and with the master API key.
const DASHBOARDS: [&str; 8] = [
    "overview",
    "queues",
    "queues/Telemetry/failed-jobs",
    "redis",
    "clickhouse-cluster",
    "clickhouse-telemetry-ingestion",
    "clickhouse-telemetry-ingestion-by-project",
    "postgres-cluster",
];

/// A signed-in master admin's alone.
const SIGNED_IN_ONLY: [(Method, &str); 4] = [
    (Method::GET, "postgres-activity"),
    (Method::POST, "query/postgres"),
    (Method::POST, "query/clickhouse"),
    (Method::POST, "query/redis"),
];

fn asked(
    method: &Method,
    path: &str,
    by: Option<(&str, &str)>,
) -> Result<Request<Body>, axum::http::Error> {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/admin/health/{path}"));
    match by {
        Some((name, value)) => request.header(name, value),
        None => request,
    }
    .body(Body::empty())
}

#[tokio::test]
async fn an_address_of_the_enterprise_edition_says_so_to_a_master_admin() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let auth = Arc::new(InMemoryAuthResolver::new("dashboards-jwt-secret"));
    let signed_in = |user_id: Uuid, is_master_admin: bool| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: Some("dashboards-session".to_string()),
            is_master_admin,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
        .map(|jwt| format!("Bearer {jwt}"))
    };
    let admin = signed_in(seed_master_admin(&pool).await?, true)?;
    let somebody = signed_in(Uuid::new_v4(), false)?;
    let master_key = Uuid::new_v4();
    auth.set_master_api_key(master_key, None);
    let master_key = master_key.to_string();
    let state = AdminState::new(
        pool,
        AdminSettings {
            host: "oneuptime.example.com".to_string(),
            encryption: ou_admin::certificates::EncryptionSecrets::new(
                "an encryption secret",
                None,
            ),
        },
        AdminServices {
            cluster_key: cluster_key_gate(),
            rate_limit_store: None,
            client_ip: ou_security::ClientIpResolver::default(),
            installation_health: None,
        },
    )
    .with_auth_resolver(auth as Arc<dyn AuthResolver>);
    // Beside the routes every edition has, as the server mounts them.
    let router = build_admin_router(state.clone()).merge(enterprise_dashboards::routes(state));

    let session = Some(("authorization", admin.as_str()));
    let key = Some(("apikey", master_key.as_str()));
    let not_an_admin = Some(("authorization", somebody.as_str()));
    let dashboards = DASHBOARDS.map(|path| (Method::GET, path));
    for (method, path) in dashboards.iter().chain(&SIGNED_IN_ONLY) {
        let is_dashboard = DASHBOARDS.contains(path);
        for (by, status) in [
            (None, 401),
            (not_an_admin, 422),
            (session, 402),
            (key, if is_dashboard { 402 } else { 401 }),
        ] {
            let answer = send(&router, asked(method, path, by)?).await?;
            let said: Value = answer.json()?;
            assert_eq!(answer.status, status, "{method} {path} by {by:?}: {said}");
            assert_eq!(
                said["error"] == COMMUNITY_EDITION_MESSAGE,
                status == 402,
                "{method} {path} by {by:?}: {said}"
            );
        }
    }

    // What the Community Edition has answers as before.
    let health = send(&router, asked(&Method::GET, "migrations", session)?).await?;
    assert_eq!(health.status, 200, "{}", health.body);
    let retry = asked(
        &Method::POST,
        "queues/NoSuchQueue/failed-jobs/retry",
        session,
    )?;
    let retry = send(&router, retry).await?;
    assert_ne!(retry.status, 402, "{}", retry.body);
    Ok(())
}
