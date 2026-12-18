//! Ask AI's setup actions, one call each, outside the chat (Node's `SetupActionAPI` and
//! `SetupActionRunner`, #7241), on PostgreSQL: `POST /api/setup-actions/run` makes what an
//! approved Ask AI card makes, as the person who called it, and answers with it in the card's
//! words - or refuses, before anything is made, with the status and the words Node gave.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_ai::store::{AiPipelineStore, PgAiPipelinesStore};
use ou_ai::*;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

const API_KEY: &str = "b7777777-7777-4777-8777-777777777777";
const READ_ONLY_TOKEN: &str = "a read-only mcp delegation";

/// The server's static provider: never asked, as no action here asks a model.
#[derive(Debug, Default)]
struct StaticProvider;

#[async_trait]
impl LlmCompletionBackend for StaticProvider {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::Unanswered(
            "the static provider must not be asked".to_string(),
        ))
    }
}

fn static_provider_config() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-static".to_string()),
        base_url: None,
        model_name: Some("static-model".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

struct Fixture {
    pool: PgPool,
    app: Router,
    resolver: Arc<InMemoryAuthResolver>,
    project: Uuid,
    owner: Uuid,
    reader: Uuid,
}

async fn seed_user(pool: &PgPool) -> Result<Uuid, Failure> {
    let id = Uuid::new_v4();
    let email = format!("setup-{id}@example.test");
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(id)
        .bind(&email)
        .execute(pool)
        .await?;
    Ok(id)
}

/// The server with the setup action route, a project, its owner, someone who may only read its
/// incidents, an API key of the project, and a connection of the owner's authorized read-only.
async fn fixture(pool: PgPool, server_products: Option<&str>) -> Result<Fixture, Failure> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(&pool)
    .await?;
    let owner = seed_user(&pool).await?;
    let reader = seed_user(&pool).await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("setup-action-run-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let access = |permission: &str| UserTenantAccessPermission {
        permissions: vec![UserPermission::allow(permission)],
        is_sso_sign_in_awaited: false,
    };
    resolver.set_user_tenant_permissions(
        owner.to_string(),
        project.to_string(),
        access("ProjectOwner"),
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        reader.to_string(),
        project.to_string(),
        access("ReadProjectIncident"),
        Vec::new(),
    );
    resolver.add_project_api_key(
        Uuid::parse_str(API_KEY)?,
        &project.to_string(),
        Uuid::new_v4().to_string(),
        "Agent",
        access("ProjectOwner"),
        false,
    );
    resolver.add_mcp_token(
        READ_ONLY_TOKEN,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-1".to_string(),
            client_name: "Claude".to_string(),
            user_id: owner.to_string(),
            project_id: project.to_string(),
            can_write: false,
        },
    );

    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(
        &mut hooks,
        &ou_model_hooks::ModelHookDeps::new().with_postgres(pool.clone()),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let mut state = AiState::with_pipeline_store(
        static_provider_config(),
        billing,
        Arc::new(StaticProvider) as Arc<dyn LlmCompletionBackend>,
        Arc::new(PgAiPipelinesStore::with_service(
            pool.clone(),
            Arc::clone(&service),
        )) as Arc<dyn AiPipelineStore>,
    )
    .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
    .with_dashboard_url("https://oneuptime.example/dashboard");
    if let Some(starting_value) = server_products {
        state = state.with_server_products(ServerProducts::new(
            Arc::clone(&service),
            starting_value,
            false,
        ));
    }
    let fixture = Fixture {
        pool,
        app: build_app_pipelines_router(Arc::new(state)),
        resolver,
        project,
        owner,
        reader,
    };
    fixture.seed_monitor_statuses().await?;
    Ok(fixture)
}

/// Who calls the route.
#[derive(Debug, Clone, Copy)]
enum Caller {
    Person(Uuid),
    ApiKey,
    ReadOnlyConnection,
    Nobody,
}

impl Fixture {
    /// The statuses and the severities a new monitor's criteria name, as a project's first ones
    /// are, and its people on its team.
    async fn seed_monitor_statuses(&self) -> Result<(), Failure> {
        let slug = |prefix: &str| format!("{prefix}-{}", Uuid::new_v4().simple());
        // Its people on its team, as members of a project are.
        let team: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, 'Team', $2) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(slug("team"))
        .fetch_one(&self.pool)
        .await?;
        for user in [self.owner, self.reader] {
            sqlx::query(
                r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, $1, $2, $3, TRUE)"#,
            )
            .bind(self.project)
            .bind(team)
            .bind(user)
            .execute(&self.pool)
            .await?;
        }
        for (name, operational, offline, priority) in
            [("Operational", true, false, 1), ("Offline", false, true, 2)]
        {
            sqlx::query(
                r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", "isOfflineState", priority)
                   VALUES (1, $1, $2, $3, '#22c55e', $4, $5, $6)"#,
            )
            .bind(self.project)
            .bind(name)
            .bind(slug(name))
            .bind(operational)
            .bind(offline)
            .bind(priority)
            .execute(&self.pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Critical', $2, '#ef4444', 1)"#,
        )
        .bind(self.project)
        .bind(slug("critical"))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'High', $2, '#f97316', 1)"#,
        )
        .bind(self.project)
        .bind(slug("high"))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `POST /api/setup-actions/run` with `body`, as `caller`: the status and the answer.
    async fn run(&self, caller: Caller, body: Value) -> Result<(StatusCode, Value), Failure> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/api/setup-actions/run")
            .header(header::CONTENT_TYPE, "application/json");
        match caller {
            Caller::Person(user) => {
                let session = self.resolver.sign_user_jwt(&UserSessionClaims {
                    user_id: user.to_string(),
                    session_id: None,
                    is_master_admin: false,
                    exp: None,
                })?;
                request = request
                    .header(header::AUTHORIZATION, format!("Bearer {session}"))
                    .header("tenantid", self.project.to_string());
            }
            Caller::ApiKey => {
                request = request
                    .header("apikey", API_KEY)
                    .header("tenantid", self.project.to_string());
            }
            Caller::ReadOnlyConnection => {
                request = request.header("x-oneuptime-mcp-delegation", READ_ONLY_TOKEN);
            }
            Caller::Nobody => {}
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(serde_json::to_vec(&body)?))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, answer))
    }

    /// The project's monitors, by name.
    async fn monitors(&self) -> Result<Vec<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT "name" FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "name""#,
        )
        .bind(self.project)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn error_of(answer: &Value) -> &str {
    answer["message"]
        .as_str()
        .or_else(|| answer["error"].as_str())
        .unwrap_or_default()
}

#[tokio::test]
async fn an_agents_call_makes_the_monitor_an_approved_card_makes_and_says_so_in_its_words(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, None).await?;

    // What the caller hands beside the schema's arguments is dropped before anything is read.
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": " set_up_website_monitoring ",
                "arguments": { "address": "example.com", "checkEveryMinutes": 1, "monitorId": "smuggled" },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let monitor = sqlx::query(
        r#"SELECT "_id", "name", "monitorType", "monitoringInterval", "createdByUserId"
             FROM "Monitor" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let monitor_id: Uuid = monitor.try_get("_id")?;
    assert_eq!(monitor.try_get::<String, _>("name")?, "example.com");
    assert_eq!(monitor.try_get::<String, _>("monitorType")?, "Website");
    assert_eq!(
        monitor.try_get::<String, _>("monitoringInterval")?,
        "* * * * *"
    );
    assert_eq!(
        monitor.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(f.owner)
    );
    let owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MonitorOwnerUser" WHERE "monitorId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(monitor_id)
    .bind(f.owner)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(owners, 1, "the person owns the monitor");

    assert_eq!(answer["action"], "set_up_website_monitoring");
    assert_eq!(answer["title"], "Set up monitoring for example.com");
    let details: Vec<&str> = answer["details"]
        .as_array()
        .map(|details| details.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(
        details
            .first()
            .is_some_and(|line| line
                .starts_with("A website monitor checks https://example.com every minute.")),
        "{answer}"
    );
    let message = answer["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("Created the Website monitor \"example.com\""),
        "{message}"
    );
    // Its words point to OneUptime's own pages: there is no card, and no test page under it.
    assert!(message.contains("No test page was sent."), "{message}");
    assert!(!message.contains("Under your answer"), "{message}");
    assert_eq!(
        answer["record"],
        json!({ "type": "MonitorView", "params": { "monitorId": monitor_id.to_string() } })
    );

    // A second identical call makes none: the address is checked already.
    let (status, again) = f
        .run(
            Caller::Person(f.owner),
            json!({ "action": "set_up_website_monitoring", "arguments": { "address": "example.com" } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
    assert!(
        error_of(&again).starts_with("Nothing was set up:"),
        "{again}"
    );
    assert_eq!(f.monitors().await?, vec!["example.com".to_string()]);
    Ok(())
}

#[tokio::test]
async fn nothing_is_made_for_a_call_that_is_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, None).await?;
    let website =
        json!({ "action": "set_up_website_monitoring", "arguments": { "address": "example.com" } });

    let cases: Vec<(Caller, Value, StatusCode, &str)> = vec![
        // A project API key is no person.
        (
            Caller::ApiKey,
            website.clone(),
            StatusCode::FORBIDDEN,
            "set_up_website_monitoring acts as the person signed in to OneUptime, as Ask AI's setup actions do: what it makes is theirs, made with their permissions, and a policy it changes can page them. A project API key is not a person, so it cannot set things up. Connect this MCP client by signing in to OneUptime (OAuth) to use it, or create the records one by one with the create tools.",
        ),
        // A connection authorized as read-only.
        (
            Caller::ReadOnlyConnection,
            website.clone(),
            StatusCode::FORBIDDEN,
            "This connection was authorized as read-only, and setting things up makes changes. Connect again with read and write access to set things up.",
        ),
        // Nobody.
        (
            Caller::Nobody,
            website.clone(),
            StatusCode::UNAUTHORIZED,
            "Authentication required. Please sign in to access this resource.",
        ),
        // No action, one that is none, one of Node's not run here yet, and arguments that are
        // not an object.
        (
            Caller::Person(f.owner),
            json!({ "arguments": {} }),
            StatusCode::BAD_REQUEST,
            "Name the setup action to run in action, such as set_up_website_monitoring.",
        ),
        (
            Caller::Person(f.owner),
            json!({ "action": "drop_database" }),
            StatusCode::BAD_REQUEST,
            "Unknown setup action \"drop_database\". It is one of: set_up_website_monitoring, set_up_monitor, set_up_service_monitor, set_up_slo, apply_setup_health_fix, set_up_paging, add_to_on_call_policy, invite_people, set_how_to_reach_me, publish_status_page, add_monitors_to_status_page, who_is_told.",
        ),
        (
            Caller::Person(f.owner),
            json!({ "action": "set_up_paging", "arguments": {} }),
            StatusCode::BAD_REQUEST,
            "set_up_paging cannot run on this server yet: it has not been ported. Nothing was set up. It is tracked in https://github.com/OneUptime/oneuptime/issues/14784.",
        ),
        (
            Caller::Person(f.owner),
            json!({ "action": "set_up_website_monitoring", "arguments": ["example.com"] }),
            StatusCode::BAD_REQUEST,
            "The arguments of set_up_website_monitoring must be a JSON object.",
        ),
    ];
    for (caller, body, status, words) in cases {
        let (got, answer) = f.run(caller, body.clone()).await?;
        assert_eq!(
            (got, error_of(&answer)),
            (status, words),
            "{caller:?} {body}"
        );
    }

    // A person whose role may not make it is told what it needs.
    let (status, answer) = f.run(Caller::Person(f.reader), website).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert!(!error_of(&answer).is_empty(), "{answer}");
    assert!(f.monitors().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_action_whose_product_is_switched_off_is_refused_before_anything_is_read() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, Some("StatusPages,Incidents")).await?;
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({ "action": "set_up_website_monitoring", "arguments": { "address": "example.com" } }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert!(error_of(&answer).contains("Monitors"), "{answer}");
    assert!(f.monitors().await?.is_empty());
    Ok(())
}
