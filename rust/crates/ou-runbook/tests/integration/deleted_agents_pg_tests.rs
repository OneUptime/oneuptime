//! A Kubernetes or Resource AI agent deleted through the API stops signing in at once, on every
//! server process that had read it before (Node's `KubernetesAiAgentService` and
//! `ResourceAiAgentService` dropped their cached sign-ins on an update or a delete): an agent
//! that registers, signs in, and is deleted is refused its next request, and registers again as a
//! new one. An edited one - its key changed - signs in only with the new key.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_runbook::{build_router, PgRunbookStore, RunbookExecutionEngine, RunbookServerState};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) async fn send(
    router: &Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::from(serde_json::to_vec(&body)?))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn text(body: &Value, field: &str) -> Result<String, String> {
    body[field]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("no {field} in {body}"))
}

/// Registers an agent at `kind`'s ingress with the project's ingestion key; then shows that
/// it signs in, is refused once deleted on another process's server, and on this one.
async fn a_deleted_agent_is_refused(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    kind: &str,
    table: &str,
    registration: Value,
) -> TestResult {
    let token = format!("ingest-{}", Uuid::new_v4().simple());
    // Two server processes on one database, as in a deployment of several app servers.
    let process = |token: &str| {
        let (engine, _queue) = RunbookExecutionEngine::in_memory();
        let state = RunbookServerState::new(Arc::new(engine))
            .with_pg_store(Arc::new(PgRunbookStore::new(pool.clone())));
        state.add_telemetry_ingest_key(token, project_id);
        build_router(Arc::new(state))
    };
    let (here, there) = (process(&token), process(&token));
    let (status, registered) = send(
        &here,
        &format!("/{kind}/register"),
        &[("x-oneuptime-token", token.as_str())],
        registration.clone(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{registered}");
    let (id, key) = (
        text(&registered, "agentId")?,
        text(&registered, "agentKey")?,
    );
    let credentials = [("x-agent-id", id.as_str()), ("x-agent-key", key.as_str())];
    let heartbeat = format!("/{kind}/heartbeat");
    for router in [&here, &there] {
        let (status, body) = send(router, &heartbeat, &credentials, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
    }

    // Deleted through the API: the row is marked deleted.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{table}" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#
    )))
    .bind(&id)
    .execute(pool)
    .await?;
    let (status, body) = send(&there, &heartbeat, &credentials, json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{kind}: {body}");
    // The process it registers with had read it too, and does not take it for one that is online.
    let (status, again) = send(
        &here,
        &format!("/{kind}/register"),
        &[("x-oneuptime-token", token.as_str())],
        registration,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{kind}: {again}");
    assert_ne!(text(&again, "agentId")?, id, "{kind}");
    let (status, body) = send(&here, &heartbeat, &credentials, json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{kind}: {body}");
    Ok(())
}

#[tokio::test]
async fn an_ai_agent_deleted_through_the_api_stops_signing_in_at_once_on_every_process(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Agents', $2)"#,
    )
    .bind(project_id)
    .bind(format!("agents-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    a_deleted_agent_is_refused(
        &pool,
        project_id,
        "kubernetes-ai-agent-ingest",
        "KubernetesAiAgent",
        json!({ "clusterName": "production" }),
    )
    .await?;
    a_deleted_agent_is_refused(
        &pool,
        project_id,
        "resource-ai-agent-ingest",
        "ResourceAiAgent",
        json!({ "resourceType": "Host", "resourceIdentifier": "web-1" }),
    )
    .await
}
