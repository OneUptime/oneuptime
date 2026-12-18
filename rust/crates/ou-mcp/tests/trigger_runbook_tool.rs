//! `trigger_runbook` starts a run of a runbook as Node's tool did (#14784): as its caller, an
//! API key too, through the run route, which holds the run to the permission to run runbooks,
//! the runbook's labels (`RunbookRunAccess`, #14674) and the records it is linked to - a run
//! written for each start it allows, none for one it refuses, and the refusals Node gave.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_mcp::closed_loop_tools::TRIGGER_RUNBOOK_TOOL_NAME;
use ou_mcp::telemetry_tools::suggestion_for_status;
use ou_mcp::*;
use ou_runbook::{PgRunbookStore, RunbookExecutionEngine, RunbookServerState};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "trigger-runbook-tool-secret";
const DASHBOARD: &str = "https://oneuptime.test/dashboard";
const RUN_REFUSED: &str = "You do not have permission to start runbook executions in this project.";

/// The app's routes as the MCP server calls them in process: here, the runbook routes.
#[derive(Debug, Clone)]
struct Routes(Router);

#[async_trait::async_trait]
impl McpApiClient for Routes {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json");
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let request = request
            .body(Body::from(body.to_string()))
            .map_err(|e| e.to_string())?;
        let response = match self.0.clone().oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let status = response.status().as_u16();
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(McpApiResponse { status, body })
    }
}

/// The API keys the tests call with.
struct Keys {
    member: String,
    payments_runner: String,
    viewer: String,
    read_only: String,
    master: String,
}

struct World {
    pool: PgPool,
    app: Router,
    keys: Keys,
    project: Uuid,
    payments: Uuid,
    search: Uuid,
}

fn grant(permission: &str, labels: &[Uuid]) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: vec![
            UserPermission::allow(permission).with_labels(labels.iter().map(ToString::to_string))
        ],
        is_sso_sign_in_awaited: false,
    }
}

async fn world() -> Result<Option<(ou_testkit::TestPgDatabase, World)>, Box<dyn std::error::Error>>
{
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let [project, payments, search] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Runbooks', $1::text, NOW(), NOW())"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    for (label, name) in [(payments, "payments"), (search, "search")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, '#000000', NOW(), NOW())"#,
        )
        .bind(label)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let keys = Keys {
        member: Uuid::new_v4().to_string(),
        payments_runner: Uuid::new_v4().to_string(),
        viewer: Uuid::new_v4().to_string(),
        read_only: Uuid::new_v4().to_string(),
        master: Uuid::new_v4().to_string(),
    };
    for (key, access, is_read_only) in [
        (&keys.member, grant("ProjectMember", &[]), false),
        (
            &keys.payments_runner,
            grant("RunbookMember", &[payments]),
            false,
        ),
        (&keys.viewer, grant("Viewer", &[]), false),
        (&keys.read_only, grant("ProjectMember", &[]), true),
    ] {
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            project.to_string(),
            Uuid::new_v4().to_string(),
            "Agent",
            access,
            is_read_only,
        );
    }
    resolver.set_master_api_key(Uuid::parse_str(&keys.master)?, None);

    // The runbook routes, on the test's database.
    let (engine, _queue) = RunbookExecutionEngine::in_memory();
    let runbooks = RunbookServerState::new(Arc::new(engine))
        .with_pg_store(Arc::new(PgRunbookStore::new(pool.clone())))
        .with_auth_resolver(resolver.clone());
    let routes = ou_runbook::build_router(Arc::new(runbooks));

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let backend = PgMcpBackend::with_auth_resolver(service, resolver.clone())
        .with_api_client(Arc::new(Routes(routes)))
        .with_dashboard_base_url(DASHBOARD);
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(backend),
        Arc::new(PgApiKeyVerifier::new(resolver)),
    ));
    Ok(Some((
        database,
        World {
            pool,
            app: build_router(state),
            keys,
            project,
            payments,
            search,
        },
    )))
}

impl World {
    async fn call(
        &self,
        api_key: &str,
        arguments: Value,
    ) -> Result<(bool, Value), Box<dyn std::error::Error>> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": TRIGGER_RUNBOOK_TOOL_NAME, "arguments": arguments }
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(HEADER_X_API_KEY, api_key)
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&bytes)?;
        let result = &answer["result"];
        Ok((
            result["isError"].as_bool().unwrap_or(false),
            result["structuredContent"].clone(),
        ))
    }

    /// A runbook of the project labelled `label`, with a manual step.
    async fn runbook(&self, name: &str, label: Uuid) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        let steps = json!([{ "id": "check", "name": "Check", "stepType": "Manual", "order": 1 }]);
        sqlx::query(
            r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled",
                   "steps", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, TRUE, $4, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(steps)
        .execute(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "RunbookLabel" ("runbookId", "labelId") VALUES ($1, $2)"#)
            .bind(id)
            .bind(label)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    async fn runs_of(&self, runbook: Uuid) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let rows: Vec<sqlx::types::Json<Value>> = sqlx::query_scalar(
            r#"SELECT jsonb_build_object('id', "_id", 'status', "status",
                   'triggeredByUserId', "triggeredByUserId", 'triggerType', "triggerType")
               FROM "RunbookExecution" WHERE "runbookId" = $1"#,
        )
        .bind(runbook)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|row| row.0).collect())
    }
}

/// A refusal as Node's `buildErrorResult` answered it.
fn refused(status: u16, error: &str) -> Value {
    json!({
        "success": false,
        "tool": TRIGGER_RUNBOOK_TOOL_NAME,
        "error": error,
        "statusCode": status,
        "suggestion": suggestion_for_status(status, false),
    })
}

#[tokio::test]
async fn a_run_is_started_where_the_callers_grant_reaches_the_runbook() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let refund = w.runbook("Refund", w.payments).await?;
    let reindex = w.runbook("Reindex", w.search).await?;

    let (failed, answer) = w
        .call(&w.keys.member, json!({ "runbookId": refund.to_string() }))
        .await?;
    assert!(!failed, "{answer}");
    let runs = w.runs_of(refund).await?;
    assert_eq!(runs.len(), 1);
    assert_eq!(answer["success"], true);
    assert_eq!(answer["tool"], TRIGGER_RUNBOOK_TOOL_NAME);
    assert_eq!(answer["runbookId"], refund.to_string());
    assert_eq!(answer["runbookName"], "Refund");
    assert_eq!(answer["runbookExecutionId"], runs[0]["id"]);
    assert_eq!(answer["status"], runs[0]["status"]);
    assert_eq!(runs[0]["triggerType"], "Manual");
    // An API key's run names no person.
    assert_eq!(runs[0]["triggeredByUserId"], Value::Null);
    assert_eq!(
        answer["citation"],
        json!({
            "label": "Runbook started: Refund",
            "url": format!("{DASHBOARD}/{}/runbooks/{refund}", w.project),
        })
    );

    // A Runbook Member of the payments label runs its runbook, and not the search one's.
    let (failed, answer) = w
        .call(
            &w.keys.payments_runner,
            json!({ "runbookId": refund.to_string() }),
        )
        .await?;
    assert!(!failed, "{answer}");
    assert_eq!(w.runs_of(refund).await?.len(), 2);
    let (failed, answer) = w
        .call(
            &w.keys.payments_runner,
            json!({ "runbookId": reindex.to_string() }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer, refused(422, RUN_REFUSED));
    assert!(w.runs_of(reindex).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn what_node_refused_starts_nothing() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let refund = w.runbook("Refund", w.payments).await?;
    let arguments = json!({ "runbookId": refund.to_string() });

    // A key that may not run runbooks is refused before any record is read.
    let (failed, answer) = w.call(&w.keys.viewer, arguments.clone()).await?;
    assert!(failed);
    assert_eq!(answer, refused(422, RUN_REFUSED));
    let (failed, answer) = w
        .call(
            &w.keys.viewer,
            json!({ "runbookId": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer, refused(422, RUN_REFUSED));

    // A runbook that is not the project's, and records the caller cannot read, are not found.
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "runbookId": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer, refused(404, "Runbook not found."));
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "runbookId": refund.to_string(), "incidentId": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert!(failed);
    assert_eq!(
        answer,
        refused(404, "Incident not found (or you do not have access to it).")
    );

    // A read-only key, and the Master API Key, start nothing.
    for key in [&w.keys.read_only, &w.keys.master] {
        let (failed, answer) = w.call(key, arguments.clone()).await?;
        assert!(failed, "{answer}");
    }
    let (failed, answer) = w.call(&w.keys.member, json!({})).await?;
    assert!(failed);
    assert_eq!(answer["statusCode"], 400);
    assert!(w.runs_of(refund).await?.is_empty());
    Ok(())
}
