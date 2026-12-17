//! The Security product's own routes on the test PostgreSQL, answered as Node's answer them: what
//! pasted log lines become.

mod common;

use axum::http::{Method, StatusCode};
use common::{member_headers, send_json, HttpResponse, TestResult};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The platform over `pool`.
fn pg_state(pool: &PgPool) -> Arc<PlatformDomainState> {
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    Arc::new(PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ))
}

/// A project that trusts what `trusted_proxies` lists, and whose access logs end with the
/// X-Forwarded-For header when `reads_forwarded_for`.
async fn seed_project(
    pool: &PgPool,
    trusted_proxies: &str,
    reads_forwarded_for: bool,
) -> TestResult<String> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType",
               "securityTrustedProxies", "securityReadAccessLogForwardedFor",
               "createdAt", "updatedAt")
           VALUES ($1, 'Security', $2, 1, 'System', $3, $4, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("security-{}", project.simple()))
    .bind(trusted_proxies)
    .bind(reads_forwarded_for)
    .execute(pool)
    .await?;
    Ok(project.to_string())
}

async fn ask(
    state: &Arc<PlatformDomainState>,
    (project, permissions): (&str, &str),
    path: &str,
    body: Value,
) -> TestResult<HttpResponse> {
    let user = Uuid::new_v4().to_string();
    send_json(
        &common::router(Arc::clone(state)),
        Method::POST,
        path,
        &member_headers(&user, project, permissions),
        &body,
    )
    .await
}

#[tokio::test]
async fn pasted_log_lines_are_read_as_the_projects_log_scan_reads_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let state = pg_state(&pool);
    let path = "/api/security-log-lines/check";
    let injection = |first: &str| {
        format!(
            r#"{first} - - [10/Oct/2026:13:55:36 +0000] "GET /?id=1' OR '1'='1 HTTP/1.1" 200 512 "-" "curl/8.0" "198.51.100.7""#
        )
    };
    let trusting = seed_project(&pool, "203.0.113.0/24", true).await?;
    let text = [injection("10.0.0.5"), injection("203.0.113.10")].join("\n");
    let checked = ask(
        &state,
        (&trusting, "SecurityViewer"),
        path,
        json!({ "text": format!("{text}\nan everyday line") }),
    )
    .await?;
    assert_eq!(checked.status, StatusCode::OK);
    assert_eq!(
        checked.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    let checked = checked.json()?;
    assert_eq!(
        (&checked["linesRead"], &checked["eventCount"]),
        (&json!(3), &json!(2))
    );
    assert_eq!(checked["events"][0]["principalIp"], "198.51.100.7");
    assert_eq!(checked["events"][1]["principalIp"], "198.51.100.7");
    assert_eq!(
        checked["trustedProxies"],
        json!([
            { "address": "10.0.0.5", "source": "private", "edgeName": "" },
            { "address": "203.0.113.10", "source": "listed", "edgeName": "" },
        ])
    );

    // A project whose logs do not end with the header: the line's first field is its client.
    let direct = seed_project(&pool, "", false).await?;
    let checked = ask(
        &state,
        (&direct, "SecurityViewer"),
        path,
        json!({ "text": injection("10.0.0.5") }),
    )
    .await?
    .json()?;
    assert_eq!(checked["events"][0]["principalIp"], "10.0.0.5");
    assert_eq!(checked["trustedProxies"], json!([]));

    for body in [json!({}), json!({ "text": 42 }), json!(["a line"])] {
        let refused = ask(&state, (&direct, "SecurityViewer"), path, body).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            refused.json()?,
            json!({ "error": "Send the log lines to check as text, one line a line." })
        );
    }
    let refused = ask(
        &state,
        (&direct, "MonitorViewer"),
        path,
        json!({ "text": text }),
    )
    .await?;
    assert_eq!(
        refused.json()?,
        json!({ "error": "Checking a log line takes a role that can read security events." })
    );
    Ok(())
}
