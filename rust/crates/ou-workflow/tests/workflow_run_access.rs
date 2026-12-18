//! Who may start a run of a workflow by hand (Node's `WorkflowRunAccess`): past the
//! permission, the workflow is read against the grant that lets the caller run it - a Workflow
//! Member's labels decide which workflows they run, an editor's update scope which they run -
//! and a workflow that runs as more than Default is run by hand only by someone who holds what
//! it runs as. A refused run writes and queues nothing.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_jobs::PgJobQueue;
use ou_testkit::TestPgDatabase;
use ou_workflow::{
    build_router, BaseModelStore, PgBaseModelStore, PgWorkflowQueue, PgWorkflowStore,
    WorkflowEngine, WorkflowQueue, WorkflowState, WorkflowStore,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("workflow-run-access", "-encryption");
const RUN_REFUSED: &str = "You do not have permission to run this workflow.";

struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    app: Router,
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
            cluster_key: "cluster-key".to_string(),
            server_products: None,
            store,
            queue,
            model_store,
            engine: Arc::new(engine),
            schedule_reconciler: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
            huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(16)),
            member_tokens: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
            auth_resolver: None,
            cluster_key_authorization: None,
        }
        .with_auth_resolver(auth);
        Ok(Some(Self {
            _database: database,
            pool,
            app: build_router(Arc::new(state)),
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

    /// Run by hand, by whoever `cookie` signs in: the answer's status and message.
    async fn run(&self, workflow: &str, cookie: &str) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method("POST")
            .uri(format!("/workflow/manual/run/{workflow}"))
            .header("content-type", "application/json")
            .header("tenantid", self.project.as_str())
            .header("cookie", cookie)
            .body(Body::from(json!({ "data": {} }).to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, body["message"].clone()))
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
