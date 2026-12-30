//! Who may start a run of a workflow by hand (Node's `WorkflowRunAccess`): past the
//! permission, the workflow is read against the grant that lets the caller run it - a Workflow
//! Member's labels decide which workflows they run, an editor's update scope which they run -
//! and a workflow that runs as more than Default is run by hand only by someone who holds what
//! it runs as. A refused run writes and queues nothing. Who may run a workflow by hand decides
//! what its runs ask for approval.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_jobs::PgJobQueue;
use ou_security::ClusterKeyAuthorization;
use ou_testkit::TestPgDatabase;
use ou_workflow::{
    build_router, refused_approvals, run_as, start_run_by_hand, BaseModelStore, PgBaseModelStore,
    PgWorkflowQueue, PgWorkflowStore, RunByHandAsk, WorkflowEngine, WorkflowError, WorkflowQueue,
    WorkflowState, WorkflowStore,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("workflow-run-access", "-encryption");
const RUN_REFUSED: &str = "You do not have permission to run this workflow.";
const SAMPLES_REFUSED: &str = "You do not have permission to read this workflow's runs.";

struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    app: Router,
    store: Arc<dyn WorkflowStore>,
    queue: Arc<dyn WorkflowQueue>,
    project: String,
    resolver: Arc<InMemoryAuthResolver>,
}

impl Server {
    async fn start() -> Fallible<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let project = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', $2)"#,
        )
        .bind(&project)
        .bind(format!("acme-{}", &project[..8]))
        .execute(&pool)
        .await?;
        let resolver = Arc::new(InMemoryAuthResolver::new("workflow-run-access-signing"));
        resolver.add_project(ProjectAuthState {
            project_id: project.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let auth: Arc<dyn AuthResolver> = Arc::clone(&resolver) as Arc<dyn AuthResolver>;
        let store: Arc<dyn WorkflowStore> = Arc::new(
            PgWorkflowStore::new(pool.clone(), Arc::clone(&service), SECRET, None)
                .with_auth_resolver(Arc::clone(&auth)),
        );
        let queue: Arc<dyn WorkflowQueue> =
            Arc::new(PgWorkflowQueue::new(PgJobQueue::new(pool.clone())));
        let model_store: Arc<dyn BaseModelStore> =
            Arc::new(PgBaseModelStore::new(pool.clone(), Arc::clone(&service)));
        let mut engine = WorkflowEngine::in_memory(Arc::clone(&store), Arc::clone(&queue));
        engine.model_store = Arc::clone(&model_store);
        let state = WorkflowState {
            cluster_key: ClusterKeyAuthorization::in_memory(Some("cluster-key"), "unused"),
            server_products: None,
            store: Arc::clone(&store),
            queue: Arc::clone(&queue),
            model_store,
            engine: Arc::new(engine),
            schedule_reconciler: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
            huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(16)),
            member_tokens: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
            auth_resolver: None,
        }
        .with_auth_resolver(auth);
        Ok(Some(Self {
            _database: database,
            pool,
            app: build_router(Arc::new(state)),
            store,
            queue,
            project,
            resolver,
        }))
    }

    /// A person of the project holding `rows`, signed in: their session cookie.
    fn signed_in(&self, rows: Vec<UserPermission>) -> Fallible<String> {
        let user = Uuid::new_v4().to_string();
        self.resolver.set_user_global_permissions(
            &user,
            UserGlobalAccessPermission {
                project_ids: vec![self.project.clone()],
                global_permissions: vec!["User".to_string()],
            },
        );
        self.resolver.set_user_tenant_permissions(
            &user,
            &self.project,
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: Some(Uuid::new_v4().to_string()),
            is_master_admin: false,
            exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
        })?;
        Ok(format!("user-token={token}"))
    }

    async fn label(&self, name: &str) -> Fallible<String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
               VALUES ($1::uuid, 1, $2::uuid, $3, $4, '#000000')"#,
        )
        .bind(&id)
        .bind(&self.project)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), &id[..8]))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A workflow a person runs, running as `run_as`, with `label` on it.
    async fn workflow(&self, name: &str, run_as: &str, label: Option<&str>) -> Fallible<String> {
        let id = Uuid::new_v4().to_string();
        let graph = json!({
            "nodes": [{
                "id": "n-trigger",
                "data": {
                    "id": "n-trigger",
                    "metadataId": "manual",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {}
                }
            }],
            "edges": []
        });
        sqlx::query(
            r#"INSERT INTO "Workflow" (_id, version, "projectId", name, slug, "isEnabled", "isArchived", "triggerId", "triggerArguments", graph, "runAs")
               VALUES ($1::uuid, 1, $2::uuid, $3, $4, true, false, 'manual', '{}'::jsonb, $5, $6)"#,
        )
        .bind(&id)
        .bind(&self.project)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase().replace(' ', "-"), &id[..8]))
        .bind(graph)
        .bind(run_as)
        .execute(&self.pool)
        .await?;
        if let Some(label) = label {
            sqlx::query(r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1::uuid, $2::uuid)"#)
                .bind(&id)
                .bind(label)
                .execute(&self.pool)
                .await?;
        }
        Ok(id)
    }

    /// Posts `body` to `path`, as whoever `cookie` signs in: the answer's status and body.
    async fn post(&self, path: &str, cookie: &str, body: Value) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .header("tenantid", self.project.as_str())
            .header("cookie", cookie)
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Run by hand, by whoever `cookie` signs in: the answer's status and message.
    async fn run(&self, workflow: &str, cookie: &str) -> Fallible<(StatusCode, Value)> {
        let path = format!("/workflow/manual/run/{workflow}");
        let (status, body) = self.post(&path, cookie, json!({ "data": {} })).await?;
        Ok((status, body["message"].clone()))
    }

    /// A person of the project who holds `rows`.
    fn caller(&self, rows: Vec<UserPermission>) -> InteractionProps {
        let mut props =
            InteractionProps::for_user(Uuid::new_v4().to_string(), Some(self.project.as_str()));
        props.user_tenant_access_permission.insert(
            self.project.clone(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    /// Run by hand by an AI agent of a person who holds `rows`, as the MCP server starts a run.
    async fn run_for_an_ai_agent(
        &self,
        workflow: &str,
        rows: Vec<UserPermission>,
    ) -> Result<(), WorkflowError> {
        let props = self.caller(rows);
        let ask = RunByHandAsk {
            workflow_id: workflow.to_string(),
            data: json!({}),
            is_dry_run: false,
            fail_on_unresolved_references: false,
        };
        start_run_by_hand(self.store.as_ref(), self.queue.as_ref(), &props, ask).await
    }

    /// A run of `workflow` that is over and can be run again: its id.
    async fn earlier_run(&self, workflow: &str) -> Fallible<String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "WorkflowLog"
               (_id, version, "projectId", "workflowId", "workflowStatus", logs, "triggerValues")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'Success', '', $4)"#,
        )
        .bind(&id)
        .bind(&self.project)
        .bind(workflow)
        .bind(json!({ "reason": "Slow checkout" }).to_string())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// How many runs of `workflow` were written.
    async fn runs_of(&self, workflow: &str) -> Fallible<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "WorkflowLog" WHERE "workflowId" = $1::uuid"#,
        )
        .bind(workflow)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn step_samples(
        &self,
        workflow: &str,
        cookie: &str,
        component_ids: &[&str],
    ) -> Fallible<(StatusCode, Value)> {
        let path = format!("/workflow/step-samples/{workflow}");
        self.post(&path, cookie, json!({ "componentIds": component_ids }))
            .await
    }

    async fn insert_log_with_trace(
        &self,
        workflow_id: &str,
        created_at: chrono::DateTime<Utc>,
        step_trace: Value,
    ) -> Fallible<()> {
        sqlx::query(
            r#"INSERT INTO "WorkflowLog"
               (_id, version, "projectId", "workflowId", "workflowStatus", logs, "stepTrace", "createdAt", "updatedAt")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'Success', '', $4, $5, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(&self.project)
        .bind(workflow_id)
        .bind(step_trace)
        .bind(created_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_workflow_member_runs_only_the_workflows_their_labels_reach() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let staging = server.label("Staging").await?;
    let production = server.label("Production").await?;
    let on_staging = server
        .workflow("Staging deploy", "Default", Some(&staging))
        .await?;
    let on_production = server
        .workflow("Production deploy", "Default", Some(&production))
        .await?;
    let member = server.signed_in(vec![
        UserPermission::allow("WorkflowMember").with_labels([staging.as_str()])
    ])?;

    let (status, message) = server.run(&on_production, &member).await?;
    assert_eq!(
        (status, message),
        (StatusCode::UNPROCESSABLE_ENTITY, json!(RUN_REFUSED))
    );
    assert_eq!(server.runs_of(&on_production).await?, 0);

    let (status, _) = server.run(&on_staging, &member).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(server.runs_of(&on_staging).await?, 1);

    // A block on a label the workflow carries refuses it, whatever else the member holds.
    let blocked = server.signed_in(vec![
        UserPermission::allow("WorkflowMember"),
        UserPermission::block("WorkflowMember").with_labels([production.as_str()]),
    ])?;
    let (status, _) = server.run(&on_production, &blocked).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(server.runs_of(&on_production).await?, 0);
    let (status, _) = server.run(&on_staging, &blocked).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_workflow_that_runs_as_project_owner_is_run_by_hand_only_by_one() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let as_owner = server.workflow("Rotate keys", "ProjectOwner", None).await?;
    let member = server.signed_in(vec![UserPermission::allow("WorkflowMember")])?;
    let admin = server.signed_in(vec![UserPermission::allow("WorkflowAdmin")])?;
    let owner = server.signed_in(vec![UserPermission::allow("ProjectOwner")])?;

    for cookie in [&member, &admin] {
        let (status, message) = server.run(&as_owner, cookie).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{message}");
        assert!(
            message
                .as_str()
                .is_some_and(|m| m.contains("Project Owner")),
            "{message}"
        );
    }
    assert_eq!(server.runs_of(&as_owner).await?, 0);

    let (status, _) = server.run(&as_owner, &owner).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(server.runs_of(&as_owner).await?, 1);
    Ok(())
}

/// Issue #17487: five permissions run a workflow by hand, and a block without labels on any of
/// them takes running away, whatever else the person holds (`CallerPermission.holdsAnyOf`).
#[tokio::test]
async fn a_workflow_member_whose_team_blocks_editing_runs_no_workflow() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let workflow = server.workflow("Restart checkout", "Default", None).await?;
    let earlier = server.earlier_run(&workflow).await?;
    let run = format!("/workflow/manual/run/{workflow}");
    let run_again = format!("/workflow/manual/run-again/{earlier}");
    let records = format!("/workflow/run-records/{workflow}");

    let blocked = vec![
        UserPermission::allow("WorkflowMember"),
        UserPermission::block("EditWorkflow"),
    ];
    let cookie = server.signed_in(blocked.clone())?;
    for path in [&run, &run_again, &records] {
        let (status, body) = server.post(path, &cookie, json!({})).await?;
        assert_eq!(
            (status, &body["message"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!(RUN_REFUSED)),
            "{path}"
        );
    }
    let refused = server.run_for_an_ai_agent(&workflow, blocked).await;
    assert!(
        matches!(&refused, Err(WorkflowError::NotAuthorized(words)) if words == RUN_REFUSED),
        "{refused:?}"
    );
    assert_eq!(server.runs_of(&workflow).await?, 1, "only the earlier run");

    // A block on the wildcard that edits every operational resource takes away that one alone.
    let member = vec![
        UserPermission::allow("WorkflowMember"),
        UserPermission::block("EditAllOperationalResources"),
    ];
    let cookie = server.signed_in(member.clone())?;
    for (path, expected) in [
        (&run, StatusCode::OK),
        (&run_again, StatusCode::OK),
        // Let through: this workflow's trigger has no record to look up.
        (&records, StatusCode::BAD_REQUEST),
    ] {
        let (status, body) = server.post(path, &cookie, json!({})).await?;
        assert_eq!(status, expected, "{path}: {body}");
    }
    server.run_for_an_ai_agent(&workflow, member).await?;
    assert_eq!(server.runs_of(&workflow).await?, 4);
    Ok(())
}

/// Issue #18295: who approves or rejects what a run asks is who may run its workflow by hand,
/// asked of many workflows at once.
#[tokio::test]
async fn who_may_run_a_workflow_decides_what_its_runs_ask() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let staging = server.label("Staging").await?;
    let on_staging = server
        .workflow("Restart checkout", "Default", Some(&staging))
        .await?;
    let unlabelled = server.workflow("Warm up", "Default", None).await?;
    let as_owner = server
        .workflow("Rotate keys", "ProjectOwner", Some(&staging))
        .await?;
    let gone = Uuid::new_v4().to_string();
    let ids = BTreeSet::from([&on_staging, &unlabelled, &as_owner, &gone].map(String::clone));
    let another =
        "You do not have permission to run this workflow, so you cannot approve or reject its requests.";
    let not_its_owner =
        "This workflow runs as Project Owner, so only Project Owners can approve or reject its requests.";
    let runs_none =
        "You do not have permission to approve or reject workflow approval steps in this project.";

    let staging = [staging.as_str()];
    for (rows, expected) in [
        (
            vec![UserPermission::allow("WorkflowMember").with_labels(staging)],
            vec![
                (&unlabelled, another),
                (&as_owner, not_its_owner),
                (&gone, another),
            ],
        ),
        (
            vec![
                UserPermission::allow("WorkflowAdmin"),
                UserPermission::block("WorkflowAdmin").with_labels(staging),
            ],
            vec![
                (&on_staging, another),
                (&as_owner, not_its_owner),
                (&gone, another),
            ],
        ),
        (
            vec![UserPermission::allow("ProjectOwner")],
            vec![(&gone, another)],
        ),
        (
            vec![UserPermission::allow("WorkflowViewer")],
            ids.iter().map(|id| (id, runs_none)).collect(),
        ),
    ] {
        let expected: BTreeMap<String, String> = (expected.into_iter())
            .map(|(id, why)| (id.clone(), why.to_string()))
            .collect();
        let who = format!("{rows:?}");
        let refused = refused_approvals(server.store.as_ref(), &server.caller(rows), &ids).await?;
        assert_eq!(refused, expected, "{who}");
    }
    Ok(())
}

/// Issue #17487: samples of a step's values are for everybody who reads the workflow's runs
/// (`CommonAPI.assertCanReadTable` of WorkflowLog), and for nobody else.
#[tokio::test]
async fn who_reads_a_workflows_runs_gets_samples_of_its_steps() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let workflow = server.workflow("Order status", "Default", None).await?;
    server
        .insert_log_with_trace(
            &workflow,
            Utc::now(),
            json!({
                "steps": [{
                    "componentId": "webhook-1",
                    "status": "Success",
                    "completedAt": "2026-06-01T12:05:00.000Z",
                    "returnValues": { "status": 200 }
                }]
            }),
        )
        .await?;

    for role in [
        "ProjectOwner",
        "ProjectAdmin",
        "ProjectMember",
        "Viewer",
        "WorkflowAdmin",
        "WorkflowMember",
        "WorkflowViewer",
    ] {
        let reader = server.signed_in(vec![UserPermission::allow(role)])?;
        let (status, body) = server
            .step_samples(&workflow, &reader, &["webhook-1"])
            .await?;
        assert_eq!(status, StatusCode::OK, "{role}: {body}");
        assert_eq!(
            body["samples"][0]["componentId"],
            json!("webhook-1"),
            "{role}: {body}"
        );
    }

    // Reading workflows is not reading their runs, and the runs are no operational resource.
    for permission in ["ReadWorkflow", "ReadAllOperationalResources"] {
        let reader = server.signed_in(vec![UserPermission::allow(permission)])?;
        let (status, body) = server
            .step_samples(&workflow, &reader, &["webhook-1"])
            .await?;
        assert_eq!(
            (status, &body["message"]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!(SAMPLES_REFUSED)),
            "{permission}"
        );
    }

    // A block on one of the permissions that read runs is named.
    let blocked = server.signed_in(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("ReadWorkflowLog"),
        UserPermission::block("WorkflowViewer")
            .with_team(Uuid::new_v4().to_string(), Some("Contractors")),
    ])?;
    let (status, body) = server
        .step_samples(&workflow, &blocked, &["webhook-1"])
        .await?;
    assert_eq!(
        (status, &body["message"]),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            &json!("You are not authorized to read Workflow Log because Workflow Viewer is in the \"Contractors\" team's permission block list.")
        )
    );
    Ok(())
}

/// Regression test for #16603 (`R3-T7-06`): `POST /workflow/step-samples/{workflowId}` must
/// enforce per-record label allow/block RBAC on `Workflow`, paginate past 10 runs (up to 30)
/// to locate older step samples, and return Node's `Array<StepSample>` wire format.
#[tokio::test]
async fn step_samples_enforce_per_record_label_rbac_and_paginate_array_shape() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let staging = server.label("Staging").await?;
    let production = server.label("Production").await?;
    let on_staging = server
        .workflow("Staging samples", "Default", Some(&staging))
        .await?;
    let on_production = server
        .workflow("Production samples", "Default", Some(&production))
        .await?;

    let base_time = Utc::now();
    // Seed 12 runs on Staging: the oldest run (index 0, page 2) has `legacy-step`,
    // while the newest 11 runs only have `webhook-1`.
    server
        .insert_log_with_trace(
            &on_staging,
            base_time - chrono::Duration::minutes(30),
            json!({
                "steps": [{
                    "componentId": "legacy-step",
                    "status": "Success",
                    "completedAt": "2026-06-01T12:00:00.000Z",
                    "returnValues": {
                        "payload": {
                            "title": "Database failover",
                            "apiToken": "secret-tok-999"
                        }
                    }
                }]
            }),
        )
        .await?;
    for i in 1..=11 {
        server
            .insert_log_with_trace(
                &on_staging,
                base_time - chrono::Duration::minutes(20 - i),
                json!({
                    "steps": [{
                        "componentId": "webhook-1",
                        "status": "Success",
                        "completedAt": "2026-06-01T12:05:00.000Z",
                        "returnValues": { "status": 200 }
                    }]
                }),
            )
            .await?;
    }
    server
        .insert_log_with_trace(
            &on_production,
            base_time,
            json!({
                "steps": [{
                    "componentId": "prod-step",
                    "status": "Success",
                    "completedAt": "2026-06-01T12:10:00.000Z",
                    "returnValues": { "customerEmail": "vip@example.com" }
                }]
            }),
        )
        .await?;

    // Staging-scoped member holds ReadWorkflow + ReadWorkflowLog for Staging only.
    let staging_viewer = server.signed_in(vec![
        UserPermission::allow("ReadWorkflow").with_labels([staging.as_str()]),
        UserPermission::allow("ReadWorkflowLog").with_labels([staging.as_str()]),
    ])?;

    // Denied on Production workflow (per-record label allow enforced on Workflow).
    let (prod_status, prod_body) = server
        .step_samples(&on_production, &staging_viewer, &["prod-step"])
        .await?;
    assert_eq!(prod_status, StatusCode::UNPROCESSABLE_ENTITY, "{prod_body}");

    // Label-blocked viewer is also denied on Production workflow.
    let prod_blocked_viewer = server.signed_in(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("ReadWorkflowLog"),
        UserPermission::block("ReadWorkflow").with_labels([production.as_str()]),
    ])?;
    let (blocked_status, blocked_body) = server
        .step_samples(&on_production, &prod_blocked_viewer, &["prod-step"])
        .await?;
    assert_eq!(
        blocked_status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{blocked_body}"
    );

    // Allowed on Staging workflow: paginates to page 2 to find `legacy-step` and returns
    // Node's exact `Array<StepSample>` wire format with secret key hidden.
    let (staging_status, staging_body) = server
        .step_samples(&on_staging, &staging_viewer, &["legacy-step", "webhook-1"])
        .await?;
    assert_eq!(staging_status, StatusCode::OK, "{staging_body}");
    let samples = staging_body["samples"]
        .as_array()
        .ok_or("samples must be a JSON array")?;
    assert_eq!(samples.len(), 2, "{staging_body}");
    assert_eq!(samples[0]["componentId"], json!("legacy-step"));
    let payload_sample = &samples[0]["returnValues"]["payload"];
    assert_eq!(payload_sample["kind"], json!("Object"));
    assert_eq!(payload_sample["preview"], json!("2 fields"));
    assert_eq!(payload_sample["ranAt"], json!("2026-06-01T12:00:00.000Z"));
    assert_eq!(
        payload_sample["fields"],
        json!([
            { "path": "apiToken", "kind": "Text", "isHidden": true },
            { "path": "title", "kind": "Text", "preview": "\"Database failover\"" }
        ])
    );
    assert_eq!(samples[1]["componentId"], json!("webhook-1"));
    assert_eq!(
        samples[1]["returnValues"]["status"]["kind"],
        json!("Number")
    );
    Ok(())
}

#[tokio::test]
async fn resolve_for_run_loads_team_and_api_key_custom_roles_live_pg() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(server.pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    );

    let role_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let key_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "CustomRole" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2::uuid, 'Incident Operator', 'incident-operator')"#,
    )
    .bind(role_id)
    .bind(&server.project)
    .execute(&server.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRolePermission" (_id, version, "projectId", "customRoleId", permission, scope)
           VALUES (gen_random_uuid(), 1, $1::uuid, $2, 'CreateIncident', 'All')"#,
    )
    .bind(&server.project)
    .bind(role_id)
    .execute(&server.pool)
    .await?;

    // Person giver whose permission comes from TeamCustomRole alone.
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isBlocked", "isDisabled")
           VALUES ($1, 1, 'Ada Lovelace', 'ada@example.com', 'ada-lovelace', false, false)"#,
    )
    .bind(user_id)
    .execute(&server.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2::uuid, 'SRE', 'sre')"#,
    )
    .bind(team_id)
    .bind(&server.project)
    .execute(&server.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (gen_random_uuid(), 1, $1::uuid, $2, $3, true)"#,
    )
    .bind(&server.project)
    .bind(team_id)
    .bind(user_id)
    .execute(&server.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamCustomRole" (_id, version, "projectId", "teamId", "customRoleId")
           VALUES (gen_random_uuid(), 1, $1::uuid, $2, $3)"#,
    )
    .bind(&server.project)
    .bind(team_id)
    .bind(role_id)
    .execute(&server.pool)
    .await?;

    let person_grant = run_as::resolve_for_run(
        &server.pool,
        &service,
        &server.project,
        Some(&json!("CustomRole")),
        Some(&role_id.to_string()),
        Some(&user_id.to_string()),
        None,
    )
    .await?;
    assert_eq!(
        person_grant.custom_role_name.as_deref(),
        Some("Incident Operator")
    );
    assert_eq!(person_grant.given_by_name.as_deref(), Some("Ada Lovelace"));

    // API key giver whose permission comes from ApiKeyCustomRole alone.
    let future = Utc::now() + chrono::Duration::days(7);
    sqlx::query(
        r#"INSERT INTO "ApiKey" (_id, version, "projectId", name, slug, "apiKey", "expiresAt")
           VALUES ($1, 1, $2::uuid, 'Deploy Key', 'deploy-key', $3, $4)"#,
    )
    .bind(key_id)
    .bind(&server.project)
    .bind(key_id.to_string())
    .bind(future)
    .execute(&server.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyCustomRole" (_id, version, "projectId", "apiKeyId", "customRoleId")
           VALUES (gen_random_uuid(), 1, $1::uuid, $2, $3)"#,
    )
    .bind(&server.project)
    .bind(key_id)
    .bind(role_id)
    .execute(&server.pool)
    .await?;

    let key_grant = run_as::resolve_for_run(
        &server.pool,
        &service,
        &server.project,
        Some(&json!("CustomRole")),
        Some(&role_id.to_string()),
        None,
        Some(&key_id.to_string()),
    )
    .await?;
    assert_eq!(
        key_grant.custom_role_name.as_deref(),
        Some("Incident Operator")
    );
    assert_eq!(key_grant.given_by_name.as_deref(), Some("Deploy Key"));

    Ok(())
}

#[tokio::test]
async fn api_key_is_refused_on_member_workflow_routes_and_keeps_user_id_separate() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let enabled_wf = server.workflow("Enabled workflow", "Default", None).await?;
    let disabled_wf = server
        .workflow("Disabled workflow", "Default", None)
        .await?;
    sqlx::query(r#"UPDATE "Workflow" SET "isEnabled" = false WHERE "_id" = $1::uuid"#)
        .bind(&disabled_wf)
        .execute(&server.pool)
        .await?;
    let earlier_log = server.earlier_run(&enabled_wf).await?;

    let project_key_secret = Uuid::new_v4();
    let project_key_id = Uuid::new_v4().to_string();
    server.resolver.add_project_api_key(
        project_key_secret,
        &server.project,
        &project_key_id,
        "Workflow Automation Key",
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("WorkflowMember"),
                UserPermission::allow("WorkflowAdmin"),
                UserPermission::allow("ReadWorkflow"),
                UserPermission::allow("ReadWorkflowLog"),
            ],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let master_key_secret = Uuid::new_v4();
    server
        .resolver
        .set_master_api_key(master_key_secret, Some(Uuid::new_v4().to_string()));

    let post_with_key = |path: String, key: Uuid, body: Value| {
        let app = server.app.clone();
        let project = server.project.clone();
        async move {
            let request = Request::builder()
                .method("POST")
                .uri(&path)
                .header("content-type", "application/json")
                .header("tenantid", project.as_str())
                .header("apikey", key.to_string())
                .body(Body::from(body.to_string()))?;
            let response = app.oneshot(request).await?;
            let status = response.status();
            let bytes = response.into_body().collect().await?.to_bytes();
            Ok::<_, Box<dyn std::error::Error>>((
                status,
                serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
            ))
        }
    };

    let not_authorized = "You are not authorized to access this project's data.";
    for key in [project_key_secret, master_key_secret] {
        for (path, body) in [
            (
                format!("/workflow/manual/run/{enabled_wf}"),
                json!({ "data": {} }),
            ),
            (
                format!("/workflow/manual/run/{disabled_wf}"),
                json!({ "data": {} }),
            ),
            (
                format!("/workflow/manual/run-again/{earlier_log}"),
                json!({}),
            ),
            (
                format!("/workflow/run-step/{enabled_wf}"),
                json!({ "componentId": "n-trigger" }),
            ),
            (
                format!("/workflow/step-samples/{enabled_wf}"),
                json!({ "componentIds": [] }),
            ),
            (
                format!("/workflow/run-records/{enabled_wf}"),
                json!({ "search": "" }),
            ),
        ] {
            let (status, resp) = post_with_key(path.clone(), key, body).await?;
            assert_eq!(
                (status, resp["message"].clone()),
                (StatusCode::UNPROCESSABLE_ENTITY, json!(not_authorized)),
                "API key must be refused on signed-in member route {path}: {resp}"
            );
        }
    }

    // No new WorkflowLog rows were created by the refused API key requests.
    assert_eq!(server.runs_of(&enabled_wf).await?, 1);
    assert_eq!(server.runs_of(&disabled_wf).await?, 0);

    // MCP/programmatic start_run_by_hand still accepts an API key for enabled workflows without
    // writing the API key ID into startedByUserId, and refuses disabled workflows.
    let mut api_props = InteractionProps::for_api_key(
        &server.project,
        &project_key_id,
        Some("Workflow Automation Key"),
    );
    api_props.user_tenant_access_permission.insert(
        server.project.clone(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("WorkflowMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    let disabled_err = start_run_by_hand(
        server.store.as_ref(),
        server.queue.as_ref(),
        &api_props,
        RunByHandAsk {
            workflow_id: disabled_wf.clone(),
            data: json!({}),
            is_dry_run: false,
            fail_on_unresolved_references: false,
        },
    )
    .await;
    assert!(
        disabled_err.is_err(),
        "API key must not start a disabled workflow through start_run_by_hand"
    );
    assert_eq!(server.runs_of(&disabled_wf).await?, 0);

    start_run_by_hand(
        server.store.as_ref(),
        server.queue.as_ref(),
        &api_props,
        RunByHandAsk {
            workflow_id: enabled_wf.clone(),
            data: json!({}),
            is_dry_run: false,
            fail_on_unresolved_references: false,
        },
    )
    .await?;
    let key_run_starters: Vec<(Option<String>, bool)> = sqlx::query_as(
        r#"SELECT "startedByUserId"::text, COALESCE("isTestRun", false)
           FROM "WorkflowLog"
           WHERE "workflowId" = $1::uuid AND "_id" <> $2::uuid"#,
    )
    .bind(&enabled_wf)
    .bind(&earlier_log)
    .fetch_all(&server.pool)
    .await?;
    assert_eq!(key_run_starters, vec![(None, false)]);

    // A signed-in user with WorkflowAdmin still starts both enabled and disabled workflows
    // (the disabled one as a test run) with their own user ID in startedByUserId.
    let user_cookie = server.signed_in(vec![UserPermission::allow("WorkflowAdmin")])?;
    let (status, _) = server.run(&disabled_wf, &user_cookie).await?;
    assert_eq!(status, StatusCode::OK);
    let user_run: (Option<String>, bool) = sqlx::query_as(
        r#"SELECT "startedByUserId"::text, COALESCE("isTestRun", false)
           FROM "WorkflowLog"
           WHERE "workflowId" = $1::uuid"#,
    )
    .bind(&disabled_wf)
    .fetch_one(&server.pool)
    .await?;
    assert!(user_run.0.is_some());
    assert_ne!(user_run.0.as_deref(), Some(project_key_id.as_str()));
    assert!(user_run.1);
    Ok(())
}

/// Running a single step on its own with pinned outputs (`POST /workflow/run-step/{id}`) on a
/// Default workflow requires an unblocked project-wide editor, whereas full manual runs stay
/// available to scoped Workflow Members.
#[tokio::test]
async fn run_step_on_default_workflow_refuses_scoped_and_blocked_editors() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let staging = server.label("Staging").await?;
    let on_staging = server
        .workflow("Staging default", "Default", Some(&staging))
        .await?;
    let path = format!("/workflow/run-step/{on_staging}");
    let body = json!({
        "componentId": "n-trigger",
        "pinnedStepOutputs": { "prev": { "returnValues": { "ok": true } } }
    });

    let scoped_editor = server.signed_in(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("EditWorkflow").with_labels([staging.as_str()]),
    ])?;
    let blocked_editor = server.signed_in(vec![
        UserPermission::allow("WorkflowAdmin"),
        UserPermission::block("DeleteMonitor"),
    ])?;
    let wide_editor = server.signed_in(vec![
        UserPermission::allow("ReadWorkflow"),
        UserPermission::allow("EditWorkflow"),
    ])?;
    let scoped_member = server.signed_in(vec![
        UserPermission::allow("WorkflowMember").with_labels([staging.as_str()])
    ])?;

    for (who, cookie) in [("scoped", &scoped_editor), ("blocked", &blocked_editor)] {
        let (status, resp) = server.post(&path, cookie, body.clone()).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{who}: {resp}");
        assert_eq!(
            resp["message"],
            json!(run_as::DEFAULT_CHANGE_REFUSED_MESSAGE),
            "{who}: {resp}"
        );
    }
    assert_eq!(server.runs_of(&on_staging).await?, 0);

    // An unblocked project-wide editor can still run a single step.
    let (status, resp) = server.post(&path, &wide_editor, body).await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(server.runs_of(&on_staging).await?, 1);

    // A label-scoped WorkflowMember can still trigger a full manual run of the same workflow.
    let (status, resp) = server.run(&on_staging, &scoped_member).await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(server.runs_of(&on_staging).await?, 2);
    Ok(())
}
