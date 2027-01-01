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
use ou_ai::incidents_tool_reads::{
    install_incidents_tool_reader, FoundMonitor, IncidentsToolRead, IncidentsToolReader,
};
use ou_ai::store::{AiPipelineStore, PgAiPipelinesStore};
use ou_ai::*;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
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
        project.to_string(),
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
    let mut state = AiState::over_store(
        static_provider_config(),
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
    // Two locations check it: one that serves every project, and the project's own. Another
    // project's probe is none of them, whatever it is marked as.
    let other = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Other', 'other')"#,
    )
    .bind(other)
    .execute(&f.pool)
    .await?;
    for (slug, project) in [
        ("server", None),
        ("own", Some(f.project)),
        ("theirs", Some(other)),
    ] {
        sqlx::query(
            r#"INSERT INTO "Probe" ("version", "projectId", "name", "slug", "key", "probeVersion",
                   "isGlobalProbe", "shouldAutoEnableProbeOnNewMonitors")
               VALUES (1, $1, $2, $2, $2, '1.0.0', true, true)"#,
        )
        .bind(project)
        .bind(slug)
        .execute(&f.pool)
        .await?;
    }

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
    assert!(
        details.contains(&"It is checked from 2 locations."),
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
        // Action-specific API key refusals for invite_people and set_how_to_reach_me.
        (
            Caller::ApiKey,
            json!({ "action": "invite_people", "arguments": { "emails": ["ana@acme.test"] } }),
            StatusCode::FORBIDDEN,
            "invite_people sends each invitation in the name of the person signed in to OneUptime: the email says who invited them, and a reply reaches that person. A project API key is not a person, so it cannot invite anyone. Connect this MCP client by signing in to OneUptime (OAuth) to invite people.",
        ),
        (
            Caller::ApiKey,
            json!({ "action": "set_how_to_reach_me", "arguments": { "steps": [{ "by": "email" }] } }),
            StatusCode::FORBIDDEN,
            "set_how_to_reach_me sets how pages reach the person signed in to OneUptime: their own How to Reach Me. A project API key is not a person, so there is nobody whose How to Reach Me it could set. Connect this MCP client by signing in to OneUptime (OAuth) as the person to be reached.",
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

#[derive(Debug)]
struct StaticIncidentsReader {
    monitor_id: Uuid,
}

#[async_trait]
impl IncidentsToolReader for StaticIncidentsReader {
    async fn setup_health(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String> {
        Ok(IncidentsToolRead {
            text: "{}".to_string(),
            row_count: 0,
            found_monitor: None,
        })
    }

    async fn who_is_told(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        monitor: &str,
    ) -> Result<IncidentsToolRead, String> {
        Ok(IncidentsToolRead {
            text: format!(
                "Website monitor \"{monitor}\" opens a Critical incident and pages Primary."
            ),
            row_count: 1,
            found_monitor: Some(FoundMonitor {
                id: self.monitor_id,
                name: monitor.to_owned(),
            }),
        })
    }

    async fn reach_of(
        &self,
        _project_id: Uuid,
        _user_id: Uuid,
    ) -> Result<Option<ou_notifications::paging_methods::Reach>, String> {
        Ok(None)
    }
}

#[tokio::test]
async fn apply_setup_health_fix_turns_on_channel_and_creates_on_call_rules() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, None).await?;

    // 1. turn_on_channel flips Project.enableSmsNotifications from false to true.
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = FALSE WHERE "_id" = $1"#)
        .bind(f.project)
        .execute(&f.pool)
        .await?;
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "apply_setup_health_fix",
                "arguments": { "fix": "turn_on_channel", "channel": "sms" }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["action"], "apply_setup_health_fix");
    let enabled: bool =
        sqlx::query_scalar(r#"SELECT "enableSmsNotifications" FROM "Project" WHERE "_id" = $1"#)
            .bind(f.project)
            .fetch_one(&f.pool)
            .await?;
    assert!(enabled, "SMS notifications must be turned on");

    // Repeating turn_on_channel refuses: already enabled.
    let (status, again) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "apply_setup_health_fix",
                "arguments": { "fix": "turn_on_channel", "channel": "sms" }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
    assert!(
        error_of(&again).starts_with("Nothing was set up:"),
        "{again}"
    );

    // 2. create_on_call_rule creates catch-all IncidentOnCallRule and AlertOnCallRule.
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Primary', $3)"#,
    )
    .bind(policy_id)
    .bind(f.project)
    .bind(format!("primary-{}", policy_id.simple()))
    .execute(&f.pool)
    .await?;

    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "apply_setup_health_fix",
                "arguments": { "fix": "create_on_call_rule", "policy": "Primary" }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let inc_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOnCallRuleOnCallDutyPolicy"
           WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(policy_id)
    .fetch_one(&f.pool)
    .await?;
    let alert_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertOnCallRuleOnCallDutyPolicy"
           WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(policy_id)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(inc_rules, 1);
    assert_eq!(alert_rules, 1);

    // Repeating catch-all refuses: already covered.
    let (status, again) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "apply_setup_health_fix",
                "arguments": { "fix": "create_on_call_rule", "policy": "Primary" }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
    assert!(
        error_of(&again).starts_with("Nothing was set up:"),
        "{again}"
    );

    // A caller without permission is refused with 403.
    let (status, refused) = f
        .run(
            Caller::Person(f.reader),
            json!({
                "action": "apply_setup_health_fix",
                "arguments": { "fix": "turn_on_channel", "channel": "call" }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    Ok(())
}

#[tokio::test]
async fn set_how_to_reach_me_writes_all_four_rule_types_and_preserves_archived_and_custom_rules(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, None).await?;

    // Seed verified email, verified SMS, and unverified Call for f.owner.
    let email_id = Uuid::new_v4();
    let sms_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", version, "projectId", "userId", email, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, 'owner@example.test', TRUE, FALSE, '000000', 0)"#,
    )
    .bind(email_id)
    .bind(f.project)
    .bind(f.owner)
    .execute(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", version, "projectId", "userId", phone, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15550001111', TRUE, FALSE, '000000', 0)"#,
    )
    .bind(sms_id)
    .bind(f.project)
    .bind(f.owner)
    .execute(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserCall" ("_id", version, "projectId", "userId", phone, "isVerified", "isAddedByAdmin", "verificationCode", "verificationFailedAttempts")
           VALUES ($1, 1, $2, $3, '+15550002222', FALSE, FALSE, '000000', 0)"#,
    )
    .bind(call_id)
    .bind(f.project)
    .bind(f.owner)
    .execute(&f.pool)
    .await?;

    // Seed an archived incident severity with a preserved rule, and a custom channel rule.
    let archived_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'Retired', $3, '#999999', 9, TRUE)"#,
    )
    .bind(archived_sev)
    .bind(f.project)
    .bind(format!("retired-{}", archived_sev.simple()))
    .execute(&f.pool)
    .await?;
    let preserved_archived_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", version, "projectId", "userId", "ruleType", "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, $5, 0, 0, 'Critical')"#,
    )
    .bind(preserved_archived_rule)
    .bind(f.project)
    .bind(f.owner)
    .bind(archived_sev)
    .bind(email_id)
    .execute(&f.pool)
    .await?;

    let custom_channel = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CustomNotificationChannel" ("_id", version, name, transport, secret, "mqttRetain")
           VALUES ($1, 1, 'Pager Relay', 'Webhook', 'sec', FALSE)"#,
    )
    .bind(custom_channel)
    .execute(&f.pool)
    .await?;
    let active_inc_sev: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 AND "isArchived" = FALSE LIMIT 1"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let preserved_custom_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", version, "projectId", "userId", "ruleType", "incidentSeverityId", "customNotificationChannelId", "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed', $4, $5, 0, 0, 'Critical')"#,
    )
    .bind(preserved_custom_rule)
    .bind(f.project)
    .bind(f.owner)
    .bind(active_inc_sev)
    .bind(custom_channel)
    .execute(&f.pool)
    .await?;

    // Unverified-only channel is refused before saving anything.
    let (status, refused) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "set_how_to_reach_me",
                "arguments": { "steps": [{ "by": "call", "afterMinutes": 0 }] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        error_of(&refused).starts_with("Nothing was set up:"),
        "{refused}"
    );

    // Save SMS at once, then Email after 5 minutes.
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "set_how_to_reach_me",
                "arguments": {
                    "steps": [
                        { "by": "sms", "afterMinutes": 0 },
                        { "by": "email", "afterMinutes": 5 }
                    ]
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["action"], "set_how_to_reach_me");
    assert_eq!(answer["title"], "Set how pages reach you");

    // 4 rule types x 1 active severity x 2 channels = 8 managed rules, plus 2 preserved rules = 10.
    let sms_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" = $2 AND "userSmsId" = $3
             AND "notifyAfterMinutes" = 0 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .bind(f.owner)
    .bind(sms_id)
    .fetch_one(&f.pool)
    .await?;
    let email_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" = $2 AND "userEmailId" = $3
             AND "notifyAfterMinutes" = 5 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .bind(f.owner)
    .bind(email_id)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(sms_rules, 4);
    assert_eq!(email_rules, 4);

    // Archived severity rule and custom channel rule are preserved intact.
    let preserved: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationRule"
           WHERE "_id" IN ($1, $2) AND "deletedAt" IS NULL"#,
    )
    .bind(preserved_archived_rule)
    .bind(preserved_custom_rule)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(preserved, 2);

    // Repeating the identical ladder is refused cleanly.
    let (status, again) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "set_how_to_reach_me",
                "arguments": {
                    "steps": [
                        { "by": "sms", "afterMinutes": 0 },
                        { "by": "email", "afterMinutes": 5 }
                    ]
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
    assert!(
        error_of(&again).starts_with("Nothing was set up:"),
        "{again}"
    );
    Ok(())
}

#[tokio::test]
async fn add_monitors_to_status_page_adds_new_and_skips_already_shown() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, None).await?;

    let op_status: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "MonitorStatus" WHERE "projectId" = $1 AND "isOperationalState" = TRUE LIMIT 1"#,
    )
    .bind(f.project)
    .fetch_one(&f.pool)
    .await?;
    let web_id = Uuid::new_v4();
    let api_id = Uuid::new_v4();
    for (id, name) in [(web_id, "Web"), (api_id, "API")] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $4, 'Website', $5)"#,
        )
        .bind(id)
        .bind(f.project)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
        .bind(op_status)
        .execute(&f.pool)
        .await?;
    }
    let page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Acme Status', $3)"#,
    )
    .bind(page_id)
    .bind(f.project)
    .bind(format!("acme-status-{}", page_id.simple()))
    .execute(&f.pool)
    .await?;
    // Web is already shown on the page.
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", version, "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Web', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(f.project)
    .bind(page_id)
    .bind(web_id)
    .execute(&f.pool)
    .await?;

    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "add_monitors_to_status_page",
                "arguments": { "statusPage": "Acme Status", "monitors": ["Web", "API"] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["action"], "add_monitors_to_status_page");
    let shown: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageResource"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(page_id)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(shown, 2, "API added and Web not duplicated");

    // Second identical call leaves existing resources untouched and reports both already shown.
    let (status, again) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "add_monitors_to_status_page",
                "arguments": { "statusPage": "Acme Status", "monitors": ["Web", "API"] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert!(
        again["message"]
            .as_str()
            .is_some_and(|m| m.contains("Nothing was added to the status page \"Acme Status\"")),
        "{again}"
    );
    let shown_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageResource"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(page_id)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(shown_after, 2);

    // Unknown status page is refused cleanly with 400.
    let (status, missing) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "add_monitors_to_status_page",
                "arguments": { "statusPage": "No Such Page", "monitors": ["Web"] }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    assert!(
        error_of(&missing).starts_with("Nothing was set up:"),
        "{missing}"
    );
    Ok(())
}

#[tokio::test]
async fn add_to_on_call_policy_adds_to_level_one_and_creates_escalation_level() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, None).await?;

    // Give f.reader a display name and seed an SRE team.
    sqlx::query(r#"UPDATE "User" SET name = 'Ana' WHERE "_id" = $1"#)
        .bind(f.reader)
        .execute(&f.pool)
        .await?;
    let sre_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'SRE', $3)"#,
    )
    .bind(sre_team)
    .bind(f.project)
    .bind(format!("sre-{}", sre_team.simple()))
    .execute(&f.pool)
    .await?;

    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Primary', $3)"#,
    )
    .bind(policy_id)
    .bind(f.project)
    .bind(format!("primary-{}", policy_id.simple()))
    .execute(&f.pool)
    .await?;
    let level1_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", version, "projectId", "onCallDutyPolicyId", name, "order", "escalateAfterInMinutes")
           VALUES ($1, 1, $2, $3, 'Level 1', 1, 30)"#,
    )
    .bind(level1_id)
    .bind(f.project)
    .bind(policy_id)
    .execute(&f.pool)
    .await?;

    // Add Ana and SRE team to Level 1.
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "add_to_on_call_policy",
                "arguments": {
                    "policy": "Primary",
                    "alsoPage": ["Ana"],
                    "teams": ["SRE"]
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["action"], "add_to_on_call_policy");
    let rule_users: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(level1_id)
    .bind(f.reader)
    .fetch_one(&f.pool)
    .await?;
    let rule_teams: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleTeam"
           WHERE "onCallDutyPolicyEscalationRuleId" = $1 AND "teamId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(level1_id)
    .bind(sre_team)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(rule_users, 1);
    assert_eq!(rule_teams, 1);

    // Repeating Level 1 addition refuses: already paged there.
    let (status, again) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "add_to_on_call_policy",
                "arguments": {
                    "policy": "Primary",
                    "alsoPage": ["Ana"],
                    "teams": ["SRE"]
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{again}");
    assert!(
        error_of(&again).starts_with("Nothing was set up:"),
        "{again}"
    );

    // Add a new Level 2 with includeMe + afterMinutes = 10.
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "add_to_on_call_policy",
                "arguments": {
                    "policy": "Primary",
                    "includeMe": true,
                    "level": 2,
                    "afterMinutes": 10
                }
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let level1_wait: i32 = sqlx::query_scalar(
        r#"SELECT "escalateAfterInMinutes" FROM "OnCallDutyPolicyEscalationRule" WHERE "_id" = $1"#,
    )
    .bind(level1_id)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(level1_wait, 10);
    let level2_row = sqlx::query(
        r#"SELECT "_id", name FROM "OnCallDutyPolicyEscalationRule"
           WHERE "onCallDutyPolicyId" = $1 AND "order" = 2 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_id)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(level2_row.try_get::<String, _>("name")?, "Level 2");
    Ok(())
}

#[tokio::test]
async fn invite_people_checks_validation_duplicates_and_scim_push_groups() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool, None).await?;

    // Invalid email is refused cleanly.
    let (status, refused) = f
        .run(
            Caller::Person(f.owner),
            json!({ "action": "invite_people", "arguments": { "emails": ["not-an-email"] } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        error_of(&refused).starts_with("Nothing was set up:"),
        "{refused}"
    );

    // Email of an existing member is refused cleanly.
    let owner_email: String = sqlx::query_scalar(r#"SELECT email FROM "User" WHERE "_id" = $1"#)
        .bind(f.owner)
        .fetch_one(&f.pool)
        .await?;
    let (status, refused) = f
        .run(
            Caller::Person(f.owner),
            json!({ "action": "invite_people", "arguments": { "emails": [owner_email] } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        error_of(&refused).contains("in this project already"),
        "{refused}"
    );

    // Without a Members team carrying ProjectMember permission, invite_people refuses cleanly.
    let (status, no_team) = f
        .run(
            Caller::Person(f.owner),
            json!({ "action": "invite_people", "arguments": { "emails": ["new-person@acme.test"] } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{no_team}");
    assert!(
        error_of(&no_team).contains("no team could be picked"),
        "{no_team}"
    );

    // Seed a Members team with ProjectMember permission so default team selection succeeds.
    let members_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Members', $3)"#,
    )
    .bind(members_team)
    .bind(f.project)
    .bind(format!("members-{}", members_team.simple()))
    .execute(&f.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", version, "projectId", "teamId", permission, "isBlockPermission", scope)
           VALUES ($1, 1, $2, $3, 'ProjectMember', FALSE, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(f.project)
    .bind(members_team)
    .execute(&f.pool)
    .await?;

    // SCIM Push Groups enabled refuses invitations before writing anything.
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", version, "projectId", name, "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta SCIM', 'tok', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(f.project)
    .execute(&f.pool)
    .await?;
    let (status, refused) = f
        .run(
            Caller::Person(f.owner),
            json!({ "action": "invite_people", "arguments": { "emails": ["new-person@acme.test"] } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(error_of(&refused).contains("SCIM"), "{refused}");
    Ok(())
}

#[tokio::test]
async fn who_is_told_answers_person_api_key_and_read_only_connection_and_checks_permissions_and_product(
) -> TestResult {
    let monitor_id = Uuid::new_v4();
    let _ = install_incidents_tool_reader(Arc::new(StaticIncidentsReader { monitor_id }));

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone(), None).await?;
    let body = json!({
        "action": "who_is_told",
        "arguments": { "monitor": "Checkout" }
    });

    // Person, project API key, and read-only MCP connection are all allowed for who_is_told.
    for caller in [
        Caller::Person(f.owner),
        Caller::ApiKey,
        Caller::ReadOnlyConnection,
    ] {
        let (status, answer) = f.run(caller, body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{caller:?}: {answer}");
        assert_eq!(answer["action"], "who_is_told");
        assert_eq!(answer["details"], json!([]));
        assert!(
            answer["message"]
                .as_str()
                .is_some_and(|m| m.contains("Checkout")),
            "{answer}"
        );
        assert!(
            answer["record"]["type"] == "MonitorView"
                && answer["record"]["params"]["monitorId"].is_string(),
            "{answer}"
        );
    }

    // Reader without ReadMonitor permission is refused with 403.
    let (status, refused) = f.run(Caller::Person(f.reader), body.clone()).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");

    // When Monitors product is switched off, who_is_told is refused with 403.
    let f_off = fixture(pool, Some("StatusPages,Incidents")).await?;
    let (status, refused) = f_off.run(Caller::Person(f_off.owner), body).await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert!(error_of(&refused).contains("Monitors"), "{refused}");
    Ok(())
}

#[tokio::test]
async fn set_up_website_monitoring_respects_monitor_status_changed_email_setting() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = fixture(pool.clone(), None).await?;
    let event_type = "Send monitor status changed notification when I am the owner of the monitor";

    // 1. Default new member (no row): Monitor status changed is off, details and message say so
    //    without promising email, and no row is silently created.
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "set_up_website_monitoring",
                "arguments": { "address": "default-off.example" },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let details = answer["details"].to_string();
    let message = answer["message"].as_str().unwrap_or_default();
    assert!(
        details.contains(
            r#"\"Monitor status changed\" is off in your notification settings, so you are not emailed"#
        ),
        "expected off detail: {details}"
    );
    assert!(
        !details.contains("so you are emailed"),
        "must not promise email when off: {details}"
    );
    assert!(
        message.contains("Monitor status changed is off"),
        "expected off message: {message}"
    );
    assert!(
        !message.contains("so they are emailed"),
        "must not tell model they are emailed when off: {message}"
    );
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .bind(f.owner)
    .bind(event_type)
    .fetch_one(&f.pool)
    .await?;
    assert_eq!(count, 0, "must not silently create setting row");

    // 2. Explicit opt-out (row exists with alertByEmail = FALSE): stays FALSE, never told emailed.
    sqlx::query(
        r#"INSERT INTO "UserNotificationSetting" (
               "_id", "createdAt", "updatedAt", "version",
               "projectId", "userId", "eventType",
               "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
               "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
               "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
               "alertByCustomChannel"
           ) VALUES (
               $1, NOW(), NOW(), 1,
               $2, $3, $4,
               FALSE, FALSE, FALSE, FALSE,
               FALSE, FALSE, FALSE,
               FALSE, FALSE, FALSE,
               FALSE
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(f.project)
    .bind(f.owner)
    .bind(event_type)
    .execute(&f.pool)
    .await?;
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "set_up_website_monitoring",
                "arguments": { "address": "explicit-off.example" },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(answer["details"]
        .to_string()
        .contains(r#"\"Monitor status changed\" is off"#));
    let alert_by_email: bool = sqlx::query_scalar(
        r#"SELECT "alertByEmail" FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .bind(f.owner)
    .bind(event_type)
    .fetch_one(&f.pool)
    .await?;
    assert!(!alert_by_email, "explicit opt-out must stay false");

    // 3. Explicit opt-in (emailOnStatusChange: true): turns alertByEmail = TRUE and says so.
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "set_up_website_monitoring",
                "arguments": { "address": "opt-in.example", "emailOnStatusChange": true },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(
        answer["details"]
            .to_string()
            .contains(r#"turns on \"Monitor status changed\" email for you so you are emailed"#),
        "{answer}"
    );
    assert!(
        answer["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Monitor status changed email was turned on"),
        "{answer}"
    );
    let alert_by_email: bool = sqlx::query_scalar(
        r#"SELECT "alertByEmail" FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(f.project)
    .bind(f.owner)
    .bind(event_type)
    .fetch_one(&f.pool)
    .await?;
    assert!(alert_by_email, "opt-in must turn on alertByEmail");

    // 4. Now that alertByEmail is TRUE, subsequent monitor setup promises email as before.
    let (status, answer) = f
        .run(
            Caller::Person(f.owner),
            json!({
                "action": "set_up_website_monitoring",
                "arguments": { "address": "already-on.example" },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(
        answer["details"]
            .to_string()
            .contains("You own this monitor, so you are emailed when its status changes."),
        "{answer}"
    );
    assert!(
        answer["message"]
            .as_str()
            .unwrap_or_default()
            .contains("The person owns it, so they are emailed when its status changes."),
        "{answer}"
    );
    Ok(())
}
