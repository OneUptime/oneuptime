//! `trigger_workflow` queues a run of a workflow as Node's tool did (#14784): as its caller,
//! an API key too, through the workflow service's own way of starting a run by hand, which
//! holds it to the permission to run workflows, the workflow's project, its labels
//! (`WorkflowRunAccess`) and the record a record trigger is named by (`resolveRunRecordValues`,
//! #14675) - a run written and queued for each start it allows, with what it asked for, none for
//! one it refuses, and the refusals Node gave.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_jobs::PgJobQueue;
use ou_mcp::closed_loop_tools::TRIGGER_WORKFLOW_TOOL_NAME;
use ou_mcp::telemetry_tools::suggestion_for_status;
use ou_mcp::*;
use ou_workflow::{
    start_run_by_hand, PgWorkflowQueue, PgWorkflowStore, RunByHandAsk, WorkflowQueue, WorkflowStore,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "trigger-workflow-tool-secret";
const DASHBOARD: &str = "https://oneuptime.test/dashboard";
const RUN_REFUSED: &str = "You do not have permission to run this workflow.";
const NOT_THE_PROJECTS: &str = "You are not authorized to access this project's data.";

/// The workflow service, as the app hands it to the MCP server.
#[derive(Debug)]
struct WorkflowRuns {
    store: Arc<dyn WorkflowStore>,
    queue: Arc<dyn WorkflowQueue>,
}

#[async_trait]
impl McpWorkflowRuns for WorkflowRuns {
    async fn start_run(
        &self,
        props: &InteractionProps,
        ask: WorkflowRunAsk,
    ) -> Result<(), WorkflowRunRefusal> {
        let ask = RunByHandAsk {
            workflow_id: ask.workflow_id.to_string(),
            data: ask.data,
            is_dry_run: ask.is_dry_run,
            fail_on_unresolved_references: ask.fail_on_unresolved_references,
        };
        start_run_by_hand(self.store.as_ref(), self.queue.as_ref(), props, ask)
            .await
            .map_err(|error| WorkflowRunRefusal {
                status: error.http_status(),
                message: error.to_string(),
            })
    }
}

/// The API keys the tests call with.
struct Keys {
    member: String,
    deploys_runner: String,
    viewer: String,
    read_only: String,
    master: String,
}

struct World {
    pool: PgPool,
    app: Router,
    keys: Keys,
    project: Uuid,
    deploys: Uuid,
    imports: Uuid,
    incident_state: Uuid,
    severity: Uuid,
}

fn grant(rows: Vec<UserPermission>) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: rows,
        is_sso_sign_in_awaited: false,
    }
}

async fn world() -> Result<Option<(ou_testkit::TestPgDatabase, World)>, Box<dyn std::error::Error>>
{
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let [project, deploys, imports, incident_state, severity] = [(); 5].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Workflows', $1::text, NOW(), NOW())"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    for (label, name) in [(deploys, "deploys"), (imports, "imports")] {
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
    sqlx::query(
        r#"INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "order",
               "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Identified', $1::text, '#000000', 1, true, false, false)"#,
    )
    .bind(incident_state)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Sev 1', $1::text, '#000000', 1)"#,
    )
    .bind(severity)
    .bind(project)
    .execute(&pool)
    .await?;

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
        deploys_runner: Uuid::new_v4().to_string(),
        viewer: Uuid::new_v4().to_string(),
        read_only: Uuid::new_v4().to_string(),
        master: Uuid::new_v4().to_string(),
    };
    for (key, access, is_read_only) in [
        (
            &keys.member,
            grant(vec![
                UserPermission::allow("WorkflowMember"),
                UserPermission::allow("ReadProjectIncident"),
            ]),
            false,
        ),
        (
            &keys.deploys_runner,
            grant(vec![
                UserPermission::allow("WorkflowMember").with_labels([deploys.to_string()])
            ]),
            false,
        ),
        (
            &keys.viewer,
            grant(vec![UserPermission::allow("Viewer")]),
            false,
        ),
        (
            &keys.read_only,
            grant(vec![UserPermission::allow("WorkflowMember")]),
            true,
        ),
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

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let auth: Arc<dyn AuthResolver> = resolver.clone();
    let runs = WorkflowRuns {
        store: Arc::new(
            PgWorkflowStore::new(pool.clone(), Arc::clone(&service), SECRET, None)
                .with_auth_resolver(Arc::clone(&auth)),
        ),
        queue: Arc::new(PgWorkflowQueue::new(PgJobQueue::new(pool.clone()))),
    };
    let backend = PgMcpBackend::with_auth_resolver(service, auth)
        .with_workflow_runs(Arc::new(runs))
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
            deploys,
            imports,
            incident_state,
            severity,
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
            "params": { "name": TRIGGER_WORKFLOW_TOOL_NAME, "arguments": arguments }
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

    /// A workflow of the project started by `trigger_id`, labelled `label`.
    async fn workflow(
        &self,
        trigger_id: &str,
        label: Uuid,
        is_enabled: bool,
    ) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        let graph = json!({
            "nodes": [{
                "id": "n-trigger",
                "data": {
                    "id": "n-trigger",
                    "metadataId": trigger_id,
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {}
                }
            }],
            "edges": []
        });
        sqlx::query(
            r#"INSERT INTO "Workflow" (_id, version, "projectId", name, slug, "isEnabled", "isArchived",
                   "triggerId", "triggerArguments", graph, "runAs")
               VALUES ($1, 1, $2, 'Deploy', $1::text, $3, false, $4, '{}'::jsonb, $5, 'Default')"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(is_enabled)
        .bind(trigger_id)
        .bind(graph)
        .execute(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1, $2)"#)
            .bind(id)
            .bind(label)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    /// An incident of the project numbered `INC-<number>`.
    async fn incident(&self, number: i64) -> Result<Uuid, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" (_id, version, "projectId", title, slug,
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                   "incidentNumberWithPrefix", "createdByActorType")
               VALUES ($1, 1, $2, 'Database is down', $1::text, $3, $4, $5, $6, 'System')"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(self.incident_state)
        .bind(self.severity)
        .bind(number)
        .bind(format!("INC-{number}"))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The runs of `workflow` written, oldest first: their status, who started them and
    /// whether each is a test run.
    async fn runs_of(&self, workflow: Uuid) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let rows: Vec<sqlx::types::Json<Value>> = sqlx::query_scalar(
            r#"SELECT jsonb_build_object('status', "workflowStatus",
                   'startedByUserId', "startedByUserId", 'isTestRun', "isTestRun")
               FROM "WorkflowLog" WHERE "workflowId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(workflow)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|row| row.0).collect())
    }

    /// What each run of `workflow` was queued with, oldest first.
    async fn queued_for(&self, workflow: Uuid) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let rows: Vec<sqlx::types::Json<Value>> = sqlx::query_scalar(
            r#"SELECT "payload"->'data' FROM "ou_jobs"
               WHERE "queue" = 'Workflow' AND "payload"->'data'->>'workflowId' = $1
               ORDER BY "id""#,
        )
        .bind(workflow.to_string())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|row| row.0).collect())
    }
}

/// A refusal as Node's `buildErrorResult` answered it.
fn refused(status: u16, error: &str) -> Value {
    json!({
        "success": false,
        "tool": TRIGGER_WORKFLOW_TOOL_NAME,
        "error": error,
        "statusCode": status,
        "suggestion": suggestion_for_status(status, false),
    })
}

#[tokio::test]
async fn a_run_is_queued_where_the_callers_grant_reaches_the_workflow() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let deploy = w.workflow("manual", w.deploys, true).await?;
    let import = w.workflow("manual", w.imports, true).await?;

    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "workflowId": deploy.to_string(), "data": { "version": "1.2.3" } }),
        )
        .await?;
    assert!(!failed, "{answer}");
    assert_eq!(
        answer,
        json!({
            "success": true,
            "tool": TRIGGER_WORKFLOW_TOOL_NAME,
            "workflowId": deploy.to_string(),
            "status": "Scheduled",
            "isDryRun": false,
            "citation": {
                "label": format!("Workflow scheduled: {deploy}"),
                "url": format!("{DASHBOARD}/{}/workflows/{deploy}", w.project),
            },
        })
    );
    // A run written and queued with what it asked for; an API key's run names no person.
    assert_eq!(
        w.runs_of(deploy).await?,
        vec![json!({ "status": "Scheduled", "startedByUserId": null, "isTestRun": false })]
    );
    let queued = w.queued_for(deploy).await?;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["data"], json!({ "version": "1.2.3" }));
    assert_eq!(queued[0]["isDryRun"], json!(false));
    assert_eq!(queued[0].get("failOnUnresolvedReferences"), None);

    // A dry run that fails on a reference that resolves to nothing, when asked with `true`.
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({
                "workflowId": deploy.to_string(),
                "isDryRun": true,
                "failOnUnresolvedReferences": true,
            }),
        )
        .await?;
    assert!(!failed, "{answer}");
    assert_eq!(answer["isDryRun"], json!(true));
    let queued = w.queued_for(deploy).await?;
    assert_eq!(queued.len(), 2);
    assert_eq!(queued[1]["data"], json!({}));
    assert_eq!(queued[1]["isDryRun"], json!(true));
    assert_eq!(queued[1]["failOnUnresolvedReferences"], json!(true));

    // A Workflow Member of the deploys label runs its workflow, and not the imports one.
    let (failed, answer) = w
        .call(
            &w.keys.deploys_runner,
            json!({ "workflowId": deploy.to_string() }),
        )
        .await?;
    assert!(!failed, "{answer}");
    assert_eq!(w.runs_of(deploy).await?.len(), 3);
    let (failed, answer) = w
        .call(
            &w.keys.deploys_runner,
            json!({ "workflowId": import.to_string() }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer, refused(422, RUN_REFUSED));
    assert!(w.runs_of(import).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_record_trigger_runs_with_the_record_named_by_its_number() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let incident = w.incident(8).await?;
    let on_incident = w.workflow("incident-on-create", w.deploys, true).await?;

    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "workflowId": on_incident.to_string(), "data": { "_id": "INC-8" } }),
        )
        .await?;
    assert!(!failed, "{answer}");
    let queued = w.queued_for(on_incident).await?;
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["data"], json!({ "_id": incident.to_string() }));

    // A number nobody has is refused, with nothing queued.
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "workflowId": on_incident.to_string(), "data": { "_id": "INC-9" } }),
        )
        .await?;
    assert!(failed);
    assert_eq!(
        answer,
        refused(400, "No incident in this project has the number INC-9.")
    );
    // A caller who may run the workflow but not read incidents cannot look one up.
    let (failed, answer) = w
        .call(
            &w.keys.deploys_runner,
            json!({ "workflowId": on_incident.to_string(), "data": { "_id": "INC-8" } }),
        )
        .await?;
    assert!(failed);
    assert_eq!(
        answer,
        refused(
            422,
            "You don't have permission to read incidents, so you can't look one up here."
        )
    );
    assert_eq!(w.queued_for(on_incident).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn what_node_refused_queues_nothing() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let deploy = w.workflow("manual", w.deploys, true).await?;
    let off = w.workflow("manual", w.deploys, false).await?;
    let arguments = json!({ "workflowId": deploy.to_string() });

    // A key that may not run workflows is refused before any workflow is read.
    for workflow in [deploy, Uuid::new_v4()] {
        let (failed, answer) = w
            .call(
                &w.keys.viewer,
                json!({ "workflowId": workflow.to_string() }),
            )
            .await?;
        assert!(failed);
        assert_eq!(answer, refused(422, RUN_REFUSED));
    }
    // A workflow that is not the project's is refused as one of another project.
    let (failed, answer) = w
        .call(
            &w.keys.member,
            json!({ "workflowId": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert!(failed);
    assert_eq!(answer, refused(422, NOT_THE_PROJECTS));
    // A workflow that is off is started by a person alone, as a test run: never by a key.
    let (failed, answer) = w
        .call(&w.keys.member, json!({ "workflowId": off.to_string() }))
        .await?;
    assert!(failed);
    assert_eq!(answer["statusCode"], 400, "{answer}");
    assert!(w.runs_of(off).await?.is_empty());
    // `data` is a JSON object, when given.
    for data in [json!(null), json!([1]), json!("x")] {
        let (failed, answer) = w
            .call(
                &w.keys.member,
                json!({ "workflowId": deploy.to_string(), "data": data }),
            )
            .await?;
        assert!(failed);
        assert_eq!(answer, refused(400, "'data' must be a JSON object."));
    }
    // A read-only key, and the Master API Key, start nothing; nor a call naming no workflow.
    for key in [&w.keys.read_only, &w.keys.master] {
        let (failed, answer) = w.call(key, arguments.clone()).await?;
        assert!(failed, "{answer}");
    }
    let (failed, answer) = w.call(&w.keys.member, json!({})).await?;
    assert!(failed);
    assert_eq!(answer["statusCode"], 400);
    assert!(w.runs_of(deploy).await?.is_empty());
    assert!(w.queued_for(deploy).await?.is_empty());
    Ok(())
}
