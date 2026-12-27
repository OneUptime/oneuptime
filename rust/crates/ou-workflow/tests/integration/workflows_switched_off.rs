//! While a server admin has Workflows switched off (Admin Dashboard > Settings > Products,
//! or a `SERVER_PRODUCTS` starting value that leaves it out), the routes Node put behind
//! `ServerProductRoutes.refuseWhileOff(ProductKey.Workflows)` - run a workflow, run one
//! again, run one step, search a record trigger's records, and an OAuth 2.0 variable's
//! "Refresh now" - answer Node's 403 and do nothing: no run is written or queued, and no
//! identity provider is asked. The switch is read from `GlobalConfig` for each request (kept
//! for `OFF_PRODUCTS_CACHE_TTL_MS`, as Node keeps it), so switching Workflows on again serves
//! them, without a restart. Step samples only read, and Node left them alone.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::server_products::{ServerProducts, OFF_PRODUCTS_CACHE_TTL_MS};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_security::ClusterKeyAuthorization;
use ou_testkit::TestPgDatabase;
use ou_workflow::oauth2_token::{
    outbound_user_agent, PgOAuth2TokenRefresher, PinnedTokenTransport,
};
use ou_workflow::{
    build_router, BaseModelStore, PgBaseModelStore, PgWorkflowQueue, PgWorkflowStore,
    WorkflowEngine, WorkflowLogRecord, WorkflowQueue, WorkflowRunAs, WorkflowState, WorkflowStatus,
    WorkflowStepTrace, WorkflowStore, WORKFLOW_QUEUE_NAME,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("workflows-switched-off", "-encryption");
const FRESH_TOKEN: &str = "fresh-access-token-9c2e";

/// Node's `getProductOffMessage` for Workflows, switched off.
const SWITCHED_OFF: &str = "Workflows is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted.";

/// An identity provider on this machine: how many token requests it heard.
#[derive(Clone, Default)]
struct Provider {
    heard: Arc<Mutex<usize>>,
}

async fn token_endpoint(State(provider): State<Provider>, _body: Bytes) -> Response {
    *provider.heard.lock() += 1;
    axum::Json(json!({ "access_token": FRESH_TOKEN, "token_type": "Bearer", "expires_in": 3600 }))
        .into_response()
}

/// The identity provider, and its token URL.
async fn identity_provider() -> Fallible<(Provider, String)> {
    let provider = Provider::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .route("/oauth2/token", axum::routing::post(token_endpoint))
        .with_state(provider.clone());
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((provider, format!("http://{address}/oauth2/token")))
}

/// A server's workflow routes on a database of their own, with a project, its owner signed
/// in, a workflow a person runs, one a new incident starts, an earlier run of the first,
/// and an OAuth 2.0 variable whose identity provider runs on this machine.
struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: Router,
    /// The clock the server's product switches are kept by, in milliseconds.
    now_ms: Arc<AtomicI64>,
    provider: Provider,
    project: String,
    owner_cookie: String,
    manual_workflow: String,
    incident_workflow: String,
    earlier_run: String,
    variable: String,
}

impl Server {
    /// The routes Node refuses while Workflows is off, each as the Dashboard asks it.
    fn refused_routes(&self) -> Vec<(String, Value)> {
        vec![
            (
                format!("/workflow/manual/run/{}", self.manual_workflow),
                json!({ "data": { "note": "from the Run button" } }),
            ),
            (
                format!("/workflow/manual/run-again/{}", self.earlier_run),
                json!({}),
            ),
            (
                format!("/workflow/run-step/{}", self.manual_workflow),
                json!({ "componentId": "n-trigger" }),
            ),
            (
                format!("/workflow/run-records/{}", self.incident_workflow),
                json!({ "search": "" }),
            ),
            (
                format!(
                    "/api/workflow-variable/{}/refresh-oauth-token",
                    self.variable
                ),
                json!({}),
            ),
        ]
    }

    /// A POST to `uri` with `body`, by whoever `cookie` signs in, in the project.
    async fn post(&self, uri: &str, body: &Value, cookie: Option<&str>) -> Fallible<Answer> {
        let mut request = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .header("tenantid", self.project.as_str());
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_string()))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok(Answer {
            status,
            body: serde_json::from_slice(&bytes)?,
        })
    }

    /// Saves the products switched off as Admin Dashboard > Settings > Products saves them.
    async fn switch_off(&self, products: &[&str]) -> TestResult {
        sqlx::query(
            r#"UPDATE "GlobalConfig" SET "serverProducts" = $1 WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
        )
        .bind(json!({
            "off": products,
            "changedAt": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "changedByUserId": Uuid::new_v4().to_string(),
        }))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Moves the server's clock past the time a read of the switches is kept for.
    fn after_the_switches_are_read_again(&self) {
        self.now_ms
            .fetch_add(OFF_PRODUCTS_CACHE_TTL_MS, Ordering::SeqCst);
    }

    /// The runs written of the workflow a person runs: the earlier one, and any scheduled.
    async fn runs(&self) -> Fallible<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "workflowStatus" FROM "WorkflowLog" WHERE "workflowId" = $1::uuid ORDER BY "createdAt""#,
        )
        .bind(&self.manual_workflow)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The runs waiting in the workflow queue.
    async fn queued(&self) -> Fallible<i64> {
        Ok(
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = $1"#)
                .bind(WORKFLOW_QUEUE_NAME)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// The access token the variable holds, as OneUptime reads it (decrypted).
    async fn access_token(&self) -> Fallible<Option<String>> {
        let variable = self
            .service
            .find_one_by_id(
                find_table("WorkflowVariable").ok_or("no WorkflowVariable table")?,
                Uuid::parse_str(&self.variable)?,
                Some(
                    json!({ "oauthAccessToken": true })
                        .as_object()
                        .ok_or("no select")?,
                ),
                &InteractionProps::root(),
            )
            .await?
            .ok_or("no variable")?;
        Ok(variable
            .get("oauthAccessToken")
            .and_then(Value::as_str)
            .map(str::to_string))
    }
}

/// A route's answer: its status and body.
#[derive(Debug)]
struct Answer {
    status: StatusCode,
    body: Value,
}

/// A member of `project` holding `permissions`, signed in: their `user-token` cookie.
fn signed_in(
    resolver: &InMemoryAuthResolver,
    project: &str,
    permissions: &[&str],
) -> Fallible<String> {
    let user = Uuid::new_v4().to_string();
    resolver.set_user_global_permissions(
        &user,
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        &user,
        project,
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|permission| UserPermission::allow(*permission))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user,
        session_id: Some(Uuid::new_v4().to_string()),
        is_master_admin: false,
        exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
    })?;
    Ok(format!("user-token={token}"))
}

/// Writes a workflow of `project` whose trigger is `trigger_id`, as the Dashboard saves one.
async fn workflow(pool: &PgPool, project: &str, name: &str, trigger_id: &str) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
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
        r#"INSERT INTO "Workflow" (_id, version, "projectId", name, slug, "isEnabled", "isArchived", "triggerId", "triggerArguments", graph)
           VALUES ($1::uuid, 1, $2::uuid, $3, $4, true, false, $5, '{}'::jsonb, $6)"#,
    )
    .bind(&id)
    .bind(project)
    .bind(name)
    .bind(format!("{}-{}", name.to_lowercase().replace(' ', "-"), &id[..8]))
    .bind(trigger_id)
    .bind(graph)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The server, its product switches read from `GlobalConfig` and, until an admin saves
/// them, from `starting_value` (`SERVER_PRODUCTS`).
async fn start(starting_value: &str) -> Fallible<Option<Server>> {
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
    let manual_workflow = workflow(&pool, &project, "Run by hand", "manual").await?;
    let incident_workflow =
        workflow(&pool, &project, "On a new incident", "incident-on-create").await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("workflows-switched-off-signing"));
    resolver.add_project(ProjectAuthState {
        project_id: project.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let owner_cookie = signed_in(&resolver, &project, &["ProjectOwner"])?;
    let resolver: Arc<dyn AuthResolver> = resolver;

    let store = Arc::new(
        PgWorkflowStore::new(pool.clone(), Arc::clone(&service), SECRET, None)
            .with_auth_resolver(Arc::clone(&resolver)),
    );
    let earlier_run = Uuid::new_v4().to_string();
    let now = Utc::now() - chrono::Duration::minutes(5);
    store
        .save_log(WorkflowLogRecord {
            id: earlier_run.clone(),
            project_id: project.clone(),
            workflow_id: manual_workflow.clone(),
            workflow_status: WorkflowStatus::Success,
            logs: String::new(),
            step_trace: WorkflowStepTrace::default(),
            trigger_values: json!({ "note": "the first run" }).into(),
            resume_data: None,
            resume_at: None,
            created_at: now,
            started_at: Some(now),
            updated_at: now,
            completed_at: Some(now),
            started_by_user_id: None,
            run_as: WorkflowRunAs::Default,
            run_as_given_by_user_id: None,
            run_as_given_by_api_key_id: None,
            run_as_given_by_api_key_name: None,
            is_test_run: false,
            is_dry_run: false,
        })
        .await?;

    let (provider, token_url) = identity_provider().await?;
    let variable = service
        .create(
            find_table("WorkflowVariable").ok_or("no WorkflowVariable table")?,
            json!({
                "projectId": project, "name": "idp", "content": "", "isSecret": true,
                "variableType": "OAuth 2.0", "oauthGrantType": "Client Credentials",
                "oauthTokenUrl": token_url, "oauthClientId": "client-123",
                "oauthClientSecret": "client-secret-value",
                "oauthClientAuthenticationMethod": "HTTP Basic Header"
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no variable id")?
        .to_string();

    let queue: Arc<dyn WorkflowQueue> =
        Arc::new(PgWorkflowQueue::new(PgJobQueue::new(pool.clone())));
    let store: Arc<dyn WorkflowStore> = store;
    let model_store: Arc<dyn BaseModelStore> =
        Arc::new(PgBaseModelStore::new(pool.clone(), Arc::clone(&service)));
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store), Arc::clone(&queue));
    engine.model_store = Arc::clone(&model_store);
    // The identity provider runs on this machine, as `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`
    // would let a server reach it.
    engine.oauth_refresher = Arc::new(PgOAuth2TokenRefresher::new(
        Arc::clone(&service),
        Arc::new(PinnedTokenTransport::new(
            SsrfPolicy {
                allowlist: vec![AllowlistEntry::parse("127.0.0.1").ok_or("no allowlist entry")?],
                ..SsrfPolicy::default()
            },
            outbound_user_agent("18.8.0"),
        )),
        Semaphore::from_backend(None),
    ));

    let now_ms = Arc::new(AtomicI64::new(Utc::now().timestamp_millis()));
    let clock = Arc::clone(&now_ms);
    let products = ServerProducts::with_clock(
        Arc::clone(&service),
        starting_value,
        false,
        Arc::new(move || clock.load(Ordering::SeqCst)),
    );
    let state = WorkflowState {
        cluster_key: ClusterKeyAuthorization::in_memory(Some("cluster-key"), "unused"),
        server_products: None,
        store,
        queue,
        model_store,
        engine: Arc::new(engine),
        schedule_reconciler: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
        huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(16)),
        member_tokens: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
        auth_resolver: None,
    }
    .with_server_products(products)
    .with_auth_resolver(resolver);

    Ok(Some(Server {
        _database: database,
        pool,
        service,
        app: build_router(Arc::new(state)),
        now_ms,
        provider,
        project,
        owner_cookie,
        manual_workflow,
        incident_workflow,
        earlier_run,
        variable,
    }))
}

/// Switched off on Admin Dashboard > Settings > Products, each route answers Node's 403
/// with its words, whoever asks, and nothing is run, queued or asked of the identity
/// provider; the session is read first, and step samples are left alone. Switched on
/// again, with no restart, the same server runs, queues and refreshes as before.
#[tokio::test]
async fn the_workflow_routes_are_refused_while_workflows_is_switched_off() -> TestResult {
    let Some(server) = start("").await? else {
        return Ok(());
    };
    let owner = Some(server.owner_cookie.as_str());
    server.switch_off(&["workflows", "runbooks"]).await?;

    for (uri, body) in server.refused_routes() {
        let answer = server.post(&uri, &body, owner).await?;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{uri}: {answer:?}");
        assert_eq!(answer.body, json!({ "error": SWITCHED_OFF }), "{uri}");
    }
    assert_eq!(server.runs().await?, vec!["Success".to_string()]);
    assert_eq!(server.queued().await?, 0);
    assert_eq!(*server.provider.heard.lock(), 0);
    assert_eq!(server.access_token().await?, None);

    // The switch is read after the session (UserMiddleware first) and before the member: a
    // request with no session is refused for the product, one with a session that is no
    // longer valid for the session.
    let run = format!("/workflow/manual/run/{}", server.manual_workflow);
    let anonymous = server.post(&run, &json!({}), None).await?;
    assert_eq!(
        (anonymous.status, anonymous.body),
        (StatusCode::FORBIDDEN, json!({ "error": SWITCHED_OFF }))
    );
    let expired = server
        .post(&run, &json!({}), Some("user-token=not-a-session"))
        .await?;
    assert_eq!(expired.status, StatusCode::UNAUTHORIZED, "{expired:?}");
    assert_eq!(
        expired.body["message"],
        json!("AccessToken is invalid or expired. Please refresh your token.")
    );

    // Step samples only read what earlier runs wrote, and are served while it is off.
    let samples = server
        .post(
            &format!("/workflow/step-samples/{}", server.manual_workflow),
            &json!({ "componentIds": ["n-trigger"] }),
            owner,
        )
        .await?;
    assert_eq!(samples.status, StatusCode::OK, "{samples:?}");

    // Switched on again. The switches are read again within OFF_PRODUCTS_CACHE_TTL_MS, as
    // Node reads them, and the server is not restarted.
    server.switch_off(&["runbooks"]).await?;
    server.after_the_switches_are_read_again();
    let mut answers = Vec::new();
    for (uri, body) in server.refused_routes() {
        let answer = server.post(&uri, &body, owner).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {answer:?}");
        answers.push(answer.body);
    }
    let scheduled = json!({ "status": "Scheduled" });
    assert_eq!(answers[0], scheduled);
    assert_eq!(answers[1], scheduled);
    assert_eq!(answers[2], scheduled);
    // The record list: the project has no incident to list (RunRecordSearch's answer).
    assert_eq!(answers[3], json!({ "records": [] }));
    assert!(
        answers[4]["oauthAccessTokenExpiresAt"].is_string(),
        "{}",
        answers[4]
    );
    // Run, run again and run one step each wrote a run and queued it; the identity
    // provider was asked, and the variable holds what it answered.
    assert_eq!(
        server.runs().await?,
        vec!["Success", "Scheduled", "Scheduled", "Scheduled"]
    );
    assert_eq!(server.queued().await?, 3);
    assert_eq!(*server.provider.heard.lock(), 1);
    assert_eq!(server.access_token().await?, Some(FRESH_TOKEN.to_string()));
    Ok(())
}

/// A `SERVER_PRODUCTS` starting value that leaves Workflows out refuses the routes until an
/// admin saves products that include it; a read of the switches is kept for
/// `OFF_PRODUCTS_CACHE_TTL_MS`, as Node keeps it, and no longer.
#[tokio::test]
async fn a_starting_value_without_workflows_refuses_them_until_an_admin_switches_it_on(
) -> TestResult {
    let Some(server) = start("monitoring-and-status-pages").await? else {
        return Ok(());
    };
    let owner = Some(server.owner_cookie.as_str());
    let run = format!("/workflow/manual/run/{}", server.manual_workflow);
    let body = json!({ "data": {} });

    let refused = server.post(&run, &body, owner).await?;
    assert_eq!(
        (refused.status, refused.body),
        (StatusCode::FORBIDDEN, json!({ "error": SWITCHED_OFF }))
    );

    // Everything switched on, by an admin: the read kept until now still stands ...
    server.switch_off(&[]).await?;
    server
        .now_ms
        .fetch_add(OFF_PRODUCTS_CACHE_TTL_MS - 1, Ordering::SeqCst);
    let kept = server.post(&run, &body, owner).await?;
    assert_eq!(kept.status, StatusCode::FORBIDDEN, "{kept:?}");
    assert_eq!(server.queued().await?, 0);

    // ... and the next read serves the route.
    server.now_ms.fetch_add(1, Ordering::SeqCst);
    let served = server.post(&run, &body, owner).await?;
    assert_eq!(
        (served.status, served.body),
        (StatusCode::OK, json!({ "status": "Scheduled" }))
    );
    assert_eq!(server.queued().await?, 1);
    Ok(())
}
