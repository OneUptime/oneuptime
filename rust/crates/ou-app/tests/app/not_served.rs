//! The CRUD routes of the tables this server does not serve yet answer that
//! they are not served, as Node answers a request it refuses; every other
//! route is answered as before.

use axum::routing::post;
use axum::Router;
use ou_app::not_served::{not_served_message, refuse, NOT_SERVED_TABLES};
use ou_schema_ir::find_pg_table;
use serde_json::json;

use crate::support::{post_json, TestResult};

/// Routes as `BaseApiRouter` mounts them under `/api`: a table's path, and
/// the paths under it.
fn crud_routes() -> Router {
    Router::new()
        .route("/api/incident", post(|| async { "created" }))
        .route("/api/incident/get-list", post(|| async { "incidents" }))
        .route(
            "/api/incident/{id}/get-item",
            post(|| async { "an incident" }),
        )
        .route("/api/incident-state/get-list", post(|| async { "states" }))
        .route("/api/monitor/get-list", post(|| async { "monitors" }))
}

#[tokio::test]
async fn the_routes_of_a_table_not_served_answer_that_it_is_not_served() -> TestResult {
    // A name that is no table, and a table without CRUD routes, refuse
    // nothing.
    let router = refuse(
        crud_routes(),
        "/api",
        &["Incident", "NoSuchTable", "AcmeCertificate"],
    );
    let not_served = json!({ "message": "Incident is not served by this OneUptime server yet." });
    for uri in [
        "/api/incident",
        "/api/incident/get-list",
        "/api/incident/0198c2a0-7d6e-7000-8000-000000000001/get-item",
    ] {
        let answer = post_json(&router, uri, &json!({}), &[]).await?;
        assert_eq!(answer.status, 400, "{uri}");
        assert_eq!(answer.json()?, not_served, "{uri}");
    }
    // A table whose path begins with the refused one's is served.
    let states = post_json(&router, "/api/incident-state/get-list", &json!({}), &[]).await?;
    assert_eq!(
        (states.status.as_u16(), states.body.as_str()),
        (200, "states")
    );
    let monitors = post_json(&router, "/api/monitor/get-list", &json!({}), &[]).await?;
    assert_eq!(
        (monitors.status.as_u16(), monitors.body.as_str()),
        (200, "monitors")
    );
    Ok(())
}

#[tokio::test]
async fn a_router_nested_under_the_api_refuses_its_routes_under_a_table_not_served() -> TestResult {
    // The incidents, AI, platform and core routers are nested under /api, as
    // Node's BaseAPI mounts them: they refuse alike, from the whole path.
    let nested = Router::new()
        .route("/incident/active/count", post(|| async { "counted" }))
        .route("/who-is-told/draft", post(|| async { "drafted" }));
    let router = refuse(Router::new().nest("/api", nested), "/api", &["Incident"]);
    let counted = post_json(&router, "/api/incident/active/count", &json!({}), &[]).await?;
    assert_eq!(counted.status, 400, "{}", counted.body);
    assert_eq!(
        counted.json()?,
        json!({ "message": "Incident is not served by this OneUptime server yet." })
    );
    let drafted = post_json(&router, "/api/who-is-told/draft", &json!({}), &[]).await?;
    assert_eq!(
        (drafted.status.as_u16(), drafted.body.as_str()),
        (200, "drafted")
    );
    Ok(())
}

#[test]
fn every_table_not_served_is_a_postgresql_table_with_crud_routes() -> TestResult {
    for table in NOT_SERVED_TABLES {
        let descriptor =
            find_pg_table(table).ok_or_else(|| format!("{table} is no PostgreSQL table"))?;
        if descriptor.crud_api_path.is_none() {
            return Err(format!("{table} has no CRUD routes to refuse").into());
        }
    }
    // Sorted, each once, so a table is found and taken out at a glance.
    assert!(NOT_SERVED_TABLES.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(
        not_served_message("API Key"),
        "API Key is not served by this OneUptime server yet."
    );
    Ok(())
}
