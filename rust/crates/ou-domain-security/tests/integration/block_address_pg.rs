//! End-to-end PostgreSQL, ClickHouse, and HTTP tests for:
//! - One-step case address & campaign blocking (`POST /api/security-playbook-run/block-address`
//!   and `POST /api/security-playbook-run/block-campaign`, #15727);
//! - `Block Address` and `Lift Address Block` playbook steps (`SecurityPlaybooks:RunPlaybook`),
//!   including live Cloudflare enforcement, Firewall Feed pending state, unenforced failure,
//!   covering-range handling, target selection/protection/private/claimed-only filtering,
//!   unvouched proxy approval (#11389), and automatic response recording.
use async_trait::async_trait;
use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::pg_auth::{props_of_person_in_project, PgAuthResolver, PgAuthSettings};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_blocklist_reconciler::{PolicyTransport, RewriteHostTransport};
use ou_domain_platform::security_data_hooks::security_block_rules::{
    Action as BlockAction, BlockDuration, UNTIL_LIFTED_TAKES_ADMIN_MESSAGE,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_playbook_one_step::{
    start_block, OneStepBlockDeps, OneStepBlockRequest, MATCHES_UNREAD_MESSAGE,
    NOTHING_LEFT_IN_CAMPAIGN_MESSAGE, NOT_BLOCKABLE_MESSAGE, ONE_STEP_BLOCK_REFUSED_MESSAGE,
};
use ou_domain_platform::security_protected_addresses::ProtectedAddresses;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryOAuthProvider, PlatformConfig, PlatformDomainState,
    PlatformStore,
};
use ou_domain_platform::{build_api_router, PlatformAuth, PlatformError};
use ou_domain_security::executors::SecurityResponseExecutor;
use ou_domain_security::playbook::address_blocks::{lift_one, NOT_ENFORCED_ANYWHERE_ERROR};
use ou_domain_security::playbook::engine::RUN_PLAYBOOK_JOB;
use ou_domain_security::playbook::result::TargetState;
use ou_domain_security::playbook::run_hooks::{
    start_one_step_run, EngineOneStepRunStarter, OneStepRunRequest,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "security-block-address-playbook-test-secret";
const CH_TABLES: [&str; 4] = [
    "SecurityEventItemV1",
    "SpanItemV3",
    "LogItemV3",
    "ThreatIntelIndicatorItemV1",
];

// ---------------------------------------------------------------------------------------
// Test doubles for outbound mail, workspace approvals, and mock Cloudflare API
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Mailbox(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

#[derive(Debug, Default)]
struct Channels {
    approvals: Mutex<Vec<PlaybookApproval>>,
    refreshed: Mutex<Vec<String>>,
}

#[async_trait]
impl WorkspaceMessaging for Channels {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, _message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        self.approvals.lock().push(approval.clone());
        1
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, run_id: &str) {
        self.refreshed.lock().push(run_id.to_string());
    }
}

/// Captures every Cloudflare IP list item POST made by `reconcile_project_blocklist`
/// (with full Cloudflare IP Lists + Custom Rules state).
#[derive(Debug, Default)]
struct MockCloudflareState {
    lists: Mutex<Vec<Value>>,
    items: Mutex<std::collections::HashMap<String, Vec<Value>>>,
    ruleset: Mutex<Option<Value>>,
    /// `(authorization_header, list_id, item_json)`
    posts: Mutex<Vec<(String, String, Value)>>,
}

struct MockCloudflare {
    base_url: String,
    state: Arc<MockCloudflareState>,
    handle: JoinHandle<()>,
}

impl Drop for MockCloudflare {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn cf_list_zones() -> Json<Value> {
    Json(json!({
        "success": true,
        "result": [{
            "id": "zone-1",
            "name": "example.com",
            "account": { "id": "acc-1" },
            "plan": { "legacy_id": "pro" }
        }],
        "result_info": { "total_pages": 1 }
    }))
}

async fn cf_get_lists(State(state): State<Arc<MockCloudflareState>>) -> Json<Value> {
    let lists = state.lists.lock().clone();
    Json(json!({ "success": true, "result": lists }))
}

async fn cf_create_list(
    State(state): State<Arc<MockCloudflareState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let name = body["name"].as_str().unwrap_or("list").to_string();
    let list = json!({
        "id": name.clone(),
        "name": name,
        "kind": body["kind"].as_str().unwrap_or("ip"),
        "description": body["description"].as_str().unwrap_or(""),
        "num_items": 0
    });
    state.lists.lock().push(list.clone());
    Json(json!({ "success": true, "result": list }))
}

async fn cf_get_list_items(
    State(state): State<Arc<MockCloudflareState>>,
    AxumPath(list_id): AxumPath<String>,
) -> Json<Value> {
    let items = state
        .items
        .lock()
        .get(&list_id)
        .cloned()
        .unwrap_or_default();
    Json(json!({ "success": true, "result": items }))
}

async fn cf_add_list_items(
    State(state): State<Arc<MockCloudflareState>>,
    AxumPath(list_id): AxumPath<String>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut map = state.items.lock();
    let list = map.entry(list_id.clone()).or_default();
    if let Some(arr) = body.as_array() {
        for item in arr {
            state
                .posts
                .lock()
                .push((auth.clone(), list_id.clone(), item.clone()));
            list.push(json!({
                "id": format!("cf-item-{}", Uuid::new_v4().simple()),
                "ip": item["ip"].as_str().unwrap_or(""),
                "comment": item["comment"].as_str().unwrap_or("")
            }));
        }
    }
    (
        StatusCode::OK,
        Json(json!({
            "success": true,
            "result": { "operation_id": "op-1" }
        })),
    )
}

async fn cf_delete_list_items(
    State(state): State<Arc<MockCloudflareState>>,
    AxumPath(list_id): AxumPath<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let ids: std::collections::HashSet<String> = body["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v["id"].as_str().map(str::to_string))
        .collect();
    if let Some(list) = state.items.lock().get_mut(&list_id) {
        list.retain(|it| !it["id"].as_str().is_some_and(|id| ids.contains(id)));
    }
    Json(json!({
        "success": true,
        "result": { "operation_id": "op-1" }
    }))
}

async fn cf_bulk_op() -> Json<Value> {
    Json(json!({ "success": true, "result": { "status": "completed" } }))
}

async fn cf_access_rules() -> Json<Value> {
    Json(json!({
        "success": true,
        "result": [],
        "result_info": { "total_pages": 1 }
    }))
}

async fn cf_get_entrypoint(
    State(state): State<Arc<MockCloudflareState>>,
) -> (StatusCode, Json<Value>) {
    match state.ruleset.lock().clone() {
        Some(rs) => (
            StatusCode::OK,
            Json(json!({ "success": true, "result": rs })),
        ),
        None => (
            StatusCode::NOT_FOUND,
            Json(
                json!({ "success": false, "errors": [{ "code": 10003, "message": "not found" }] }),
            ),
        ),
    }
}

async fn cf_create_ruleset(
    State(state): State<Arc<MockCloudflareState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let rs = json!({
        "id": "rs-1",
        "name": body["name"].as_str().unwrap_or("default"),
        "rules": body["rules"].clone()
    });
    *state.ruleset.lock() = Some(rs.clone());
    Json(json!({ "success": true, "result": rs }))
}

async fn cf_update_ruleset(
    State(state): State<Arc<MockCloudflareState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let rs = json!({
        "id": "rs-1",
        "name": "default",
        "rules": body["rules"].clone()
    });
    *state.ruleset.lock() = Some(rs.clone());
    Json(json!({ "success": true, "result": rs }))
}

async fn spawn_mock_cloudflare() -> TestResult<MockCloudflare> {
    let state = Arc::new(MockCloudflareState::default());
    let router = Router::new()
        .route("/zones", get(cf_list_zones))
        .route(
            "/accounts/acc-1/rules/lists",
            get(cf_get_lists).post(cf_create_list),
        )
        .route(
            "/accounts/acc-1/rules/lists/{list_id}/items",
            get(cf_get_list_items)
                .post(cf_add_list_items)
                .delete(cf_delete_list_items),
        )
        .route(
            "/accounts/acc-1/rules/lists/bulk_operations/{op_id}",
            get(cf_bulk_op),
        )
        .route(
            "/accounts/acc-1/firewall/access_rules/rules",
            get(cf_access_rules),
        )
        .route(
            "/zones/{zone_id}/rulesets/phases/http_request_firewall_custom/entrypoint",
            get(cf_get_entrypoint),
        )
        .route("/zones/{zone_id}/rulesets", post(cf_create_ruleset))
        .route("/zones/{zone_id}/rulesets/{rs_id}", put(cf_update_ruleset))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok(MockCloudflare {
        base_url: format!("http://{addr}"),
        state,
        handle,
    })
}

// ---------------------------------------------------------------------------------------
// Shared PostgreSQL + ClickHouse + Platform HTTP server harness
// ---------------------------------------------------------------------------------------

struct TestWorld {
    pool: PgPool,
    service: Arc<PgService>,
    protected: Arc<ProtectedAddresses>,
    deps: ExecutorDeps,
    project: Uuid,
    other_project: Uuid,
    ana: Uuid,  // SecurityAdmin
    ben: Uuid,  // SecurityMember
    cara: Uuid, // SecurityViewer
    dan: Uuid,  // ProjectOwner
    eve: Uuid,  // ProjectAdmin
    api_key: String,
    api_base: String,
    http: reqwest::Client,
    cloudflare_mock_base: Mutex<Option<String>>,
    server_handle: JoinHandle<()>,
}

impl Drop for TestWorld {
    fn drop(&mut self) {
        self.server_handle.abort();
    }
}

async fn seed_mail_server(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'security@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    Ok(())
}

async fn create_project(pool: &PgPool, name: &str) -> TestResult<(Uuid, Uuid, Uuid)> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityCaseNumberPrefix", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'SEC-', NOW(), NOW())"#,
    )
    .bind(project)
    .bind(name)
    .bind(format!("proj-{}", project.simple()))
    .execute(pool)
    .await?;

    let medium = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isMediumPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Medium', 'medium', '#f59e0b', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(medium)
    .bind(project)
    .execute(pool)
    .await?;

    let new_status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', 'new', '#3b82f6', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(new_status)
    .bind(project)
    .execute(pool)
    .await?;

    Ok((project, medium, new_status))
}

async fn create_team_and_user(
    pool: &PgPool,
    project: Uuid,
    team_name: &str,
    permission: &str,
    user_name: &str,
    email: &str,
) -> TestResult<Uuid> {
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project)
    .bind(team_name)
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team_id)
    .bind(permission)
    .execute(pool)
    .await?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "timezone", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'UTC', NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(user_name)
    .bind(email)
    .bind(format!("usr-{}", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "isVerified", "verificationCode", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, 'verified', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(user_id)
    .bind(email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, NOW() + INTERVAL '1 day', FALSE, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(user_id)
    .bind(format!("refresh-{}", user_id.simple()))
    .execute(pool)
    .await?;
    Ok(user_id)
}

async fn create_project_api_key(pool: &PgPool, project: Uuid) -> TestResult<String> {
    let key_id = Uuid::new_v4();
    let api_key = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "apiKey", "expiresAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sec Key', $3, $4, NOW() + INTERVAL '30 days', NOW(), NOW(), 1)"#,
    )
    .bind(key_id)
    .bind(project)
    .bind(format!("key-{}", key_id.simple()))
    .bind(api_key)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "projectId", "apiKeyId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'SecurityAdmin', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(key_id)
    .execute(pool)
    .await?;
    Ok(api_key.to_string())
}

async fn setup_world(pool: &PgPool, ch: Option<ClickHouseClient>) -> TestResult<TestWorld> {
    seed_mail_server(pool).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project, _, _) = create_project(pool, "Acme").await?;
    let (other_project, _, _) = create_project(pool, "Other").await?;

    let ana = create_team_and_user(
        pool,
        project,
        "Security Admins",
        "SecurityAdmin",
        "Ana Lee",
        "ana@acme.example.com",
    )
    .await?;
    let ben = create_team_and_user(
        pool,
        project,
        "SOC",
        "SecurityMember",
        "Ben Ito",
        "ben@acme.example.com",
    )
    .await?;
    let cara = create_team_and_user(
        pool,
        project,
        "Auditors",
        "SecurityViewer",
        "Cara Ng",
        "cara@acme.example.com",
    )
    .await?;
    let dan = create_team_and_user(
        pool,
        project,
        "Owners",
        "ProjectOwner",
        "Dan Okafor",
        "dan@acme.example.com",
    )
    .await?;
    let eve = create_team_and_user(
        pool,
        project,
        "Admins",
        "ProjectAdmin",
        "Eve Park",
        "eve@acme.example.com",
    )
    .await?;
    let api_key = create_project_api_key(pool, project).await?;

    let protected = Arc::new(ProtectedAddresses::new(
        pool.clone(),
        String::new(),
        SsrfPolicy::default(),
    ));

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None)
            .with_protected_addresses(Arc::clone(&protected)),
    )?;
    let channels = Arc::new(Channels::default());
    ou_domain_security::register_model_hooks(&mut hooks, Some(pool.clone()), channels.clone())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let mailbox = Arc::new(Mailbox::default());
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ToMailbox(Arc::clone(&mailbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ));
    let workspace: Arc<dyn WorkspaceMessaging> = channels.clone();
    let mut deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]))
    .with_mail_service(mail)
    .with_workspace_messaging(Arc::clone(&workspace));
    if let Some(ch_client) = ch.clone() {
        deps = deps.with_clickhouse(ch_client);
    }

    let config = PlatformConfig {
        encryption_secret: SECRET.to_string(),
        token_signing_key: SECRET.to_string(),
        ..PlatformConfig::default()
    };
    let mut pg_store = PgPlatformStore::new(pool.clone(), &config)
        .with_protected_addresses(Arc::clone(&protected));
    if let Some(ch_client) = ch {
        pg_store = pg_store.with_clickhouse(ch_client);
    }
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            Arc::new(pg_store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
        .with_hooked_service(Arc::clone(&service))
        .with_one_step_block_run_starter(Arc::new(EngineOneStepRunStarter::new(Arc::clone(
            &service,
        ))))
        .with_workspace_messaging(workspace),
    );

    let resolver = PgAuthResolver::new(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(SECRET.to_string()),
            ..PgAuthSettings::default()
        },
    )
    .await?;
    let router = build_api_router(state, PlatformAuth::new(Arc::new(resolver)));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    Ok(TestWorld {
        pool: pool.clone(),
        service,
        protected,
        deps,
        project,
        other_project,
        ana,
        ben,
        cara,
        dan,
        eve,
        api_key,
        api_base: format!("http://{addr}"),
        http: reqwest::Client::new(),
        cloudflare_mock_base: Mutex::new(None),
        server_handle,
    })
}

impl TestWorld {
    fn user_token(&self, user_id: Uuid, email: &str, name: &str) -> String {
        let now = Utc::now().timestamp();
        sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: user_id.to_string(),
                email: email.to_string(),
                name: name.to_string(),
                timezone: Some("UTC".to_string()),
                is_master_admin: false,
                is_global_login: true,
                session_id: user_id.to_string(),
                signed_in_at_ms: Some(now * 1_000),
                last_active_at_ms: Some(now * 1_000),
            },
            now,
            3_600,
        )
    }

    async fn post_as_user(
        &self,
        path: &str,
        user_id: Uuid,
        email: &str,
        name: &str,
        body: &Value,
    ) -> TestResult<(StatusCode, Value)> {
        let token = self.user_token(user_id, email, name);
        let resp = self
            .http
            .post(format!("{}{path}", self.api_base))
            .header("tenantid", self.project.to_string())
            .header("cookie", format!("user-token={token}"))
            .json(body)
            .send()
            .await?;
        let status = StatusCode::from_u16(resp.status().as_u16())?;
        let text = resp.text().await?;
        let json: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        Ok((status, json))
    }

    async fn post_with_api_key(&self, path: &str, body: &Value) -> TestResult<(StatusCode, Value)> {
        let resp = self
            .http
            .post(format!("{}{path}", self.api_base))
            .header("tenantid", self.project.to_string())
            .header("apikey", &self.api_key)
            .json(body)
            .send()
            .await?;
        let status = StatusCode::from_u16(resp.status().as_u16())?;
        let text = resp.text().await?;
        let json: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        Ok((status, json))
    }

    async fn post_unauth(&self, path: &str, body: &Value) -> TestResult<(StatusCode, Value)> {
        let resp = self
            .http
            .post(format!("{}{path}", self.api_base))
            .header("tenantid", self.project.to_string())
            .json(body)
            .send()
            .await?;
        let status = StatusCode::from_u16(resp.status().as_u16())?;
        let text = resp.text().await?;
        let json: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({ "raw": text }));
        Ok((status, json))
    }

    async fn create_case_grouped(
        &self,
        project: Uuid,
        title: &str,
        grouping_key: Option<&str>,
        entities: Value,
    ) -> TestResult<Uuid> {
        let mut record: PgRow = Map::new();
        record.insert("projectId".to_string(), json!(project));
        record.insert("title".to_string(), json!(title));
        record.insert("source".to_string(), json!("Manual"));
        record.insert("entities".to_string(), entities);
        if let Some(key) = grouping_key {
            record.insert("groupingKey".to_string(), json!(key));
        }
        let created = self
            .service
            .create(
                find_table("SecurityCase").ok_or("SecurityCase")?,
                record,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or("case id")?;
        Ok(id)
    }

    async fn create_case(&self, project: Uuid, title: &str, entities: Value) -> TestResult<Uuid> {
        self.create_case_grouped(project, title, None, entities)
            .await
    }

    async fn insert_detection(
        &self,
        case_id: Uuid,
        group_value: &str,
        entities: Value,
        matched_events: Option<Value>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityDetection" (
                   "_id", "version", "projectId", "securityCaseId", "title", "source",
                   "severity", "fingerprint", "groupValue", "entities", "matchedEvents",
                   "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, 'Suspicious traffic', 'Detection Rule',
                   'High', $4, $5, $6, $7,
                   NOW() - INTERVAL '10 minutes', NOW() - INTERVAL '1 minute', NOW(), NOW()
               )"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(case_id)
        .bind(format!("fp-{}", id.simple()))
        .bind(group_value)
        .bind(entities)
        .bind(matched_events)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "SecurityCase" SET "detectionCount" = COALESCE("detectionCount", 0) + 1 WHERE "_id" = $1"#,
        )
        .bind(case_id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn insert_playbook(&self, name: &str, steps: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybook" (
                   "_id", "version", "projectId", "name", "steps", "trigger", "isEnabled",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, 'Manual', TRUE, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(steps)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn start_playbook_as_ana(&self, case_id: Uuid, playbook_id: Uuid) -> TestResult<Uuid> {
        let props = props_of_person_in_project(
            &self.pool,
            &self.ana.to_string(),
            &self.project.to_string(),
        )
        .await?;
        let mut record: PgRow = Map::new();
        record.insert("projectId".to_string(), json!(self.project));
        record.insert("securityCaseId".to_string(), json!(case_id));
        record.insert("securityPlaybookId".to_string(), json!(playbook_id));
        let created = self
            .service
            .create(
                find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?,
                record,
                &props,
                Vec::new(),
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
            .ok_or("run id")?;
        Ok(id)
    }

    async fn add_cloudflare_connection(&self, base_url: &str) -> TestResult<Uuid> {
        *self.cloudflare_mock_base.lock() = Some(base_url.to_string());
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityEventConnection" (
                   "_id", "version", "projectId", "name", "provider", "isEnabled",
                   "config", "secrets", "blockingSettings", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, 'Cloudflare', 'cloudflare', TRUE,
                   $3, $4, '{"isEnabled":true}'::jsonb, NOW(), NOW()
               )"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(json!({
            "accountId": "acc-1",
            "zoneId": "zone-1"
        }))
        .bind(json!({ "apiToken": "cf-secret-token" }).to_string())
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn add_defender_connection(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityEventConnection" (
                   "_id", "version", "projectId", "name", "provider", "isEnabled",
                   "config", "secrets", "blockingSettings", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, 'Defender', 'microsoft-defender-xdr', TRUE,
                   '{"blockIndicators":true}'::jsonb, '{}', '{"isEnabled":true}'::jsonb, NOW(), NOW()
               )"#,
        )
        .bind(id)
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn add_firewall_feed(&self, name: &str, served_values: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityBlocklistFeed" (
                   "_id", "version", "projectId", "name", "servedValues",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(name)
        .bind(served_values)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn drain_jobs(&self, name: &str) -> TestResult<Vec<Value>> {
        let rows: Vec<Value> =
            sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs" ORDER BY "id""#)
                .fetch_all(&self.pool)
                .await?;
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .filter(|payload| name.is_empty() || payload["jobName"] == name)
            .collect())
    }

    async fn run_queued_playbooks(&self) -> TestResult<usize> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut registry, &self.deps);
        ou_domain_platform::register_executors(&mut registry, &self.deps);
        ou_domain_security::register_executors(&mut registry, &self.deps);
        let loopback_policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let mut exec = SecurityResponseExecutor::new(self.deps.clone())
            .with_ssrf_policy(loopback_policy.clone());
        if let Some(cf_base) = self.cloudflare_mock_base.lock().clone() {
            exec = exec.with_containment_transport(Arc::new(RewriteHostTransport::new(
                Arc::new(PolicyTransport::new(loopback_policy)),
                [("https://api.cloudflare.com/client/v4", cf_base)],
            )));
        }
        registry.register_job(RUN_PLAYBOOK_JOB, Arc::new(exec));
        let jobs = self.drain_jobs(RUN_PLAYBOOK_JOB).await?;
        let count = jobs.len();
        let spec = find_job_spec(RUN_PLAYBOOK_JOB, false).ok_or("RunPlaybook spec")?;
        assert!(registry.runs(spec), "RunPlaybook must be registered");
        for payload in jobs {
            let ctx = WorkerJobContext::new(
                RUN_PLAYBOOK_JOB,
                spec.queue,
                payload,
                JobDeadline::with_timeout(Duration::from_secs(60)),
            );
            let result: Result<JobExecutionResult, HandlerError> =
                registry.resolve(spec).execute(spec, &ctx).await;
            result?;
        }
        Ok(count)
    }

    async fn run_row(&self, run_id: Uuid) -> TestResult<(String, Value, Value, Option<String>)> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "steps", "stepResults", "errorMessage"
               FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn feed_lines(&self, case_id: Uuid) -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "securityCaseFeedEventType", "feedInfoInMarkdown"
               FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt", "_id""#,
        )
        .bind(case_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn ip_entity(ip: &str) -> Value {
    json!({ "type": "IP Address", "value": ip })
}

fn peer_event(ip: &str) -> Value {
    json!({
        "eventUid": Uuid::new_v4().to_string(),
        "time": (Utc::now() - ChronoDuration::minutes(3)).to_rfc3339(),
        "principalIp": ip,
        "attributes": { "oneuptime.request.client_address_trust": "peer" },
    })
}

fn claimed_event(peer_ip: &str, claimed_ip: &str) -> Value {
    json!({
        "eventUid": Uuid::new_v4().to_string(),
        "time": (Utc::now() - ChronoDuration::minutes(3)).to_rfc3339(),
        "principalIp": peer_ip,
        "attributes": {
            "oneuptime.request.client_address_trust": "peer",
            "oneuptime.request.claimed_client_address": claimed_ip,
        },
    })
}

async fn insert_http_event(
    ch: &ClickHouseClient,
    project: Uuid,
    ip: &str,
    user_agent: &str,
    target_resource: &str,
    hours_ago: i64,
) -> TestResult {
    let time = Utc::now() - ChronoDuration::hours(hours_ago);
    let row = json!({
        "createdAt": format_clickhouse_datetime(time),
        "projectId": project.to_string(),
        "primaryEntityId": project.to_string(),
        "primaryEntityType": "Unknown",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 4,
        "categoryName": "Network Activity",
        "classUid": 4002,
        "className": "HTTP Activity",
        "activityName": "Post",
        "severityId": 2,
        "severityName": "Low",
        "statusName": "Failure",
        "message": "POST request",
        "vendorName": "Nginx",
        "productName": "Ingress",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": "", "principalHost": "", "principalIp": ip, "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 443,
        "targetResource": target_resource,
        "observables": [ip],
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "Blocked",
        "attributes": {
            "user_agent.original": user_agent,
            "oneuptime.request.client_address_trust": "peer",
        },
        "retentionDate": format_clickhouse_datetime(time + ChronoDuration::days(30)),
    });
    ch.insert_json_each_row_bytes("SecurityEventItemV1", format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

async fn insert_signed_in_auth_event(
    ch: &ClickHouseClient,
    project: Uuid,
    ip: &str,
    user: &str,
    hours_ago: i64,
) -> TestResult {
    let time = Utc::now() - ChronoDuration::hours(hours_ago);
    let row = json!({
        "createdAt": format_clickhouse_datetime(time),
        "projectId": project.to_string(),
        "primaryEntityId": project.to_string(),
        "primaryEntityType": "Unknown",
        "time": format_clickhouse_datetime64(time),
        "eventUid": Uuid::new_v4().to_string(),
        "categoryUid": 3,
        "categoryName": "Identity & Access Management",
        "classUid": 3002,
        "className": "Authentication",
        "activityName": "Logon",
        "severityId": 1,
        "severityName": "Informational",
        "statusName": "Success",
        "message": "Signed in",
        "vendorName": "App",
        "productName": "Auth",
        "ruleId": "", "ruleName": "",
        "mitreTactics": [], "mitreTechniques": [],
        "principalUser": user, "principalHost": "", "principalIp": ip, "principalProcess": "",
        "processName": "", "processPath": "", "processCommandLine": "",
        "parentProcessName": "", "parentProcessPath": "", "parentProcessCommandLine": "",
        "targetUser": "", "targetHost": "", "targetIp": "", "targetPort": 443,
        "targetResource": "/login",
        "observables": [ip, user],
        "traceId": "", "spanId": "", "sessionId": "", "requestOutcome": "Success",
        "attributes": { "oneuptime.request.client_address_trust": "peer" },
        "retentionDate": format_clickhouse_datetime(time + ChronoDuration::days(30)),
    });
    ch.insert_json_each_row_bytes("SecurityEventItemV1", format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 1: Every refusal of POST /api/security-playbook-run/block-address writes nothing
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn one_step_block_address_refuses_every_invalid_and_forbidden_case_without_writing_anything(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // Deliberately pass clickhouse = None so the "matches unread" check is also exercised.
    let w = setup_world(&pool, None).await?;

    // Seed protected entity, own Host, and covering CIDR block.
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" ("_id", "version", "projectId", "entityType", "value", "description", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IP Address', '198.51.100.128/26', 'Partners', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'web-3', 'web-3', 'host-web-3', '203.0.113.7', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "source", "reach", "expiresAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpRange', '192.0.2.0/24', 'Block', 'Active', 'Person', 'Edge', NOW() + INTERVAL '1 day', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;

    let case_id = w
        .create_case(
            w.project,
            "Brute force login",
            json!([
                ip_entity("35.205.11.131"),
                ip_entity("10.0.4.12"),
                ip_entity("198.51.100.88"),
                ip_entity("198.51.100.130"),
                ip_entity("203.0.113.7"),
                ip_entity("192.0.2.50"),
            ]),
        )
        .await?;
    w.insert_detection(
        case_id,
        "35.205.11.131",
        json!([
            ip_entity("35.205.11.131"),
            ip_entity("198.51.100.88"),
            ip_entity("198.51.100.130"),
            ip_entity("203.0.113.7"),
            ip_entity("192.0.2.50"),
        ]),
        Some(json!({
            "events": [
                claimed_event("35.205.11.131", "198.51.100.88"),
                peer_event("198.51.100.130"),
                peer_event("203.0.113.7"),
                peer_event("192.0.2.50"),
            ]
        })),
    )
    .await?;

    // A second case whose detection kept NO matchedEvents (needs ClickHouse, which is None).
    let unread_case = w
        .create_case(
            w.project,
            "No kept matches",
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;
    w.insert_detection(
        unread_case,
        "35.205.11.131",
        json!([ip_entity("35.205.11.131")]),
        None,
    )
    .await?;

    // A case in another project.
    let other_case = w
        .create_case(
            w.other_project,
            "Other project case",
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;

    // 1. Unauthenticated -> 401
    let (status, _) = w
        .post_unauth(
            "/api/security-playbook-run/block-address",
            &json!({ "securityCaseId": case_id, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 2. SecurityViewer -> 422 ONE_STEP_BLOCK_REFUSED_MESSAGE
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.cara,
            "cara@acme.example.com",
            "Cara Ng",
            &json!({ "securityCaseId": case_id, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["message"], ONE_STEP_BLOCK_REFUSED_MESSAGE);

    // 3. Project API key -> refused at route (not a human member), AND direct start_block refuses
    //    with "Only a person can block from a case."
    let (status, _) = w
        .post_with_api_key(
            "/api/security-playbook-run/block-address",
            &json!({ "securityCaseId": case_id, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let starter = EngineOneStepRunStarter::new(Arc::clone(&w.service));
    let api_props = InteractionProps {
        tenant_id: Some(w.project.to_string()),
        is_root: false,
        user_id: None,
        ..InteractionProps::default()
    };
    let direct_err = start_block(
        &OneStepBlockDeps {
            pool: &w.pool,
            service: &w.service,
            clickhouse: None,
            protected: &w.protected,
            encryption_secret: SECRET,
            starter: &starter,
        },
        w.project,
        &OneStepBlockRequest {
            security_case_id: case_id,
            value: "35.205.11.131".to_string(),
            block_action: BlockAction::Block,
            duration: BlockDuration::OneDay,
        },
        &api_props,
    )
    .await
    .err();
    assert!(
        matches!(
            direct_err,
            Some(PlatformError::BadData(ref msg)) if msg == "Only a person can block from a case."
        ),
        "unexpected error: {direct_err:?}"
    );

    // 4. Request shape validation in Node's exact words
    for (payload, expected) in [
        (
            json!({ "value": "35.205.11.131" }),
            "Name the case to block the address from.",
        ),
        (
            json!({ "securityCaseId": "bad-id", "value": "35.205.11.131" }),
            "Name the case to block the address from.",
        ),
        (
            json!({ "securityCaseId": case_id, "value": "   " }),
            "Name the address to block.",
        ),
        (
            json!({ "securityCaseId": case_id, "value": "a".repeat(101) }),
            "Name the address to block.",
        ),
        (
            json!({ "securityCaseId": case_id, "value": "35.205.11.131", "blockAction": "Drop" }),
            "Choose Block or Challenge.",
        ),
        (
            json!({ "securityCaseId": case_id, "value": "35.205.11.131", "duration": "Forever" }),
            "Choose how long the block lasts: 1 hour, 24 hours, 7 days, 30 days, or until someone lifts it.",
        ),
    ] {
        let (status, body) = w
            .post_as_user(
                "/api/security-playbook-run/block-address",
                w.ana,
                "ana@acme.example.com",
                "Ana Lee",
                &payload,
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
        assert_eq!(body["message"], expected, "{payload}");
    }

    // 5. SecurityMember asking UntilLifted -> UNTIL_LIFTED_TAKES_ADMIN_MESSAGE
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ben,
            "ben@acme.example.com",
            "Ben Ito",
            &json!({ "securityCaseId": case_id, "value": "35.205.11.131", "duration": "UntilLifted" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], UNTIL_LIFTED_TAKES_ADMIN_MESSAGE);

    // 6. Missing case / other project's case -> 404 "Security case not found."
    for missing in [Uuid::new_v4(), other_case] {
        let (status, body) = w
            .post_as_user(
                "/api/security-playbook-run/block-address",
                w.ana,
                "ana@acme.example.com",
                "Ana Lee",
                &json!({ "securityCaseId": missing, "value": "35.205.11.131" }),
            )
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        assert_eq!(body["message"], "Security case not found.");
    }

    // 7. Private address, address not on case, claimed-only address -> NOT_BLOCKABLE_MESSAGE
    for unblocked in ["10.0.4.12", "203.0.113.99", "198.51.100.88"] {
        let (status, body) = w
            .post_as_user(
                "/api/security-playbook-run/block-address",
                w.ana,
                "ana@acme.example.com",
                "Ana Lee",
                &json!({ "securityCaseId": case_id, "value": unblocked }),
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{unblocked}");
        assert_eq!(body["message"], NOT_BLOCKABLE_MESSAGE, "{unblocked}");
    }

    // 8. Unread matched events (no kept events & no ClickHouse) -> MATCHES_UNREAD_MESSAGE
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({ "securityCaseId": unread_case, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], MATCHES_UNREAD_MESSAGE);

    // 9. Already covered by active CIDR range -> Blocklist page wording naming the range
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({ "securityCaseId": case_id, "value": "192.0.2.50" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "192.0.2.50 is already blocked: 192.0.2.0/24 covers it."
    );

    // 10. Protected entity -> exact protection wording
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({ "securityCaseId": case_id, "value": "198.51.100.130" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "198.51.100.130 is inside 198.51.100.128/26. 198.51.100.128/26 is on your Protected Entities list."
    );

    // 11. Project's own Host address: masked for Ben (SecurityMember), named for Eve (ProjectAdmin)
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ben,
            "ben@acme.example.com",
            "Ben Ito",
            &json!({ "securityCaseId": case_id, "value": "203.0.113.7" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        "203.0.113.7 is one of your project's own addresses."
    );

    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.eve,
            "eve@acme.example.com",
            "Eve Park",
            &json!({ "securityCaseId": case_id, "value": "203.0.113.7" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], "203.0.113.7 is the address of host web-3.");

    // Zero runs written, zero soft-deleted holder cases written!
    let run_count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityPlaybookRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(run_count, 0, "refused requests must write zero runs");

    let deleted_cases: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityCase" WHERE "deletedAt" IS NOT NULL"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(deleted_cases, 0, "no soft-deleted holder cases may exist");
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The case of another project takes no run
// ---------------------------------------------------------------------------------------

/// A run shows the case it is on to who reads it, so the case of another project takes none: no
/// block of its address or of the address's campaign, though the caller's own project knows the
/// requests too, and no run that is made or moved as any other record is.
#[tokio::test]
async fn the_case_of_another_project_takes_no_run_however_it_is_asked_for() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&CH_TABLES).await?);
    let w = setup_world(&pool, Some(ch.clone())).await?;
    let addresses = ["35.205.11.131", "198.51.100.11"];
    for ip in addresses {
        insert_http_event(&ch, w.project, ip, "scanner/9.1", "/wp-login.php", 2).await?;
    }
    let case_of = async |project: Uuid| -> TestResult<Uuid> {
        let [address, _] = addresses;
        let entities = json!([ip_entity(address)]);
        let case = w.create_case(project, "Export by jane.doe", entities.clone());
        let case = case.await?;
        let events = json!({ "events": [peer_event(address)] });
        w.insert_detection(case, address, entities, Some(events))
            .await?;
        Ok(case)
    };
    let (own, foreign) = (case_of(w.project).await?, case_of(w.other_project).await?);
    let cases_of_runs = async || -> TestResult<Vec<Uuid>> {
        let cases = sqlx::query_scalar(r#"SELECT "securityCaseId" FROM "SecurityPlaybookRun""#);
        Ok(cases.fetch_all(&pool).await?)
    };

    let block = async |route: &str, by: (Uuid, &str), case: &str| {
        let path = format!("/api/security-playbook-run/{route}");
        let body = json!({ "securityCaseId": case, "value": addresses[0], "values": addresses });
        w.post_as_user(&path, by.0, by.1, "A member", &body).await
    };
    let admin = (w.ana, "ana@acme.example.com");
    let owner = (w.dan, "dan@acme.example.com");
    let id = foreign.to_string();
    for route in ["block-address", "block-campaign"] {
        for (by, case) in [(admin, &id), (owner, &id), (owner, &id.to_uppercase())] {
            let (status, body) = block(route, by, case).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{route} on {case}: {body}");
            assert_eq!(body["message"], "Security case not found.", "{route}");
        }
    }

    let runs = find_table("SecurityPlaybookRun").ok_or("SecurityPlaybookRun")?;
    let steps = json!([{ "id": "block", "action": "Block Address", "requiresApproval": true,
                         "config": { "blockAction": "Block", "duration": "OneDay" } }]);
    let playbook = w.insert_playbook("Contain", steps).await?;
    let project = w.project.to_string();
    let props = props_of_person_in_project(&pool, &w.dan.to_string(), &project).await?;
    for named in [
        vec![("securityCaseId", json!(foreign))],
        vec![("securityCase", json!({ "_id": foreign }))],
        vec![
            ("securityCaseId", json!(own)),
            ("securityCase", json!({ "_id": foreign })),
        ],
    ] {
        let mut run = PgRow::from_iter([
            ("projectId".to_string(), json!(project)),
            ("securityPlaybookId".to_string(), json!(playbook)),
        ]);
        let case = named.iter().cloned();
        run.extend(case.map(|(column, id)| (column.to_string(), id)));
        let refused = w.service.create(runs, run, &props, Vec::new()).await.err();
        assert!(
            matches!(refused, Some(DbError::BadData(_))),
            "{named:?}: {refused:?}"
        );
    }
    let made = cases_of_runs().await?;
    assert!(made.is_empty(), "{made:?}");

    // The project's own case takes one, which stays on it.
    let (status, body) = block("block-campaign", owner, &own.to_string()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run = Uuid::parse_str(body["runId"].as_str().ok_or("runId")?)?;
    let moved = PgRow::from_iter([("securityCaseId".to_string(), json!(foreign))]);
    let moving = w.service.update_one_by_id(runs, run, moved, None, &props);
    let refused = moving.await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(cases_of_runs().await?, [own]);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 2: Approval rule (Admin/Owner vs Member), duplicate refusal, and end-to-end execution
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn one_step_block_approval_rule_and_duplicate_run_refusal_match_node() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool, None).await?;
    let cf = spawn_mock_cloudflare().await?;
    w.add_cloudflare_connection(&cf.base_url).await?;

    let case_id = w
        .create_case(
            w.project,
            "Credential stuffing",
            json!([
                ip_entity("35.205.11.131"),
                ip_entity("198.51.100.41"),
                ip_entity("198.51.100.42"),
                ip_entity("198.51.100.44"),
            ]),
        )
        .await?;
    w.drain_jobs("").await?;

    // Ana (SecurityAdmin) starts Challenge + UntilLifted -> needsApproval: false
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({
                "securityCaseId": case_id,
                "value": "35.205.11.131",
                "blockAction": "Challenge",
                "duration": "UntilLifted",
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["needsApproval"], json!(false));
    let ana_run_id = Uuid::parse_str(body["runId"].as_str().ok_or("runId")?)?;

    // Inspect stored run before worker executes
    let (pb_id, pb_name, trigger, triggered_by, run_status, steps, results): (
        Option<Uuid>,
        String,
        String,
        Option<Uuid>,
        String,
        Value,
        Value,
    ) = sqlx::query_as(
        r#"SELECT "securityPlaybookId", "playbookName", "trigger", "triggeredByUserId",
                  "status", "steps", "stepResults"
           FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
    )
    .bind(ana_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pb_id, None);
    assert_eq!(pb_name, "Block the address");
    assert_eq!(trigger, "Manual");
    assert_eq!(triggered_by, Some(w.ana));
    assert_eq!(run_status, "Queued");
    assert_eq!(steps[0]["action"], "Block Address");
    assert_eq!(steps[0]["config"]["blockAction"], "Challenge");
    assert_eq!(steps[0]["config"]["duration"], "UntilLifted");
    assert_eq!(steps[0]["requiresApproval"], json!(false));
    assert_eq!(
        steps[0]["approvalTurnedOff"]["byUserId"],
        json!(w.ana.to_string())
    );
    assert_eq!(
        results[0]["targets"],
        json!([{
            "type": "IP Address",
            "value": "35.205.11.131",
            "reason": "On the Case",
            "state": "Proposed",
        }])
    );

    // No block created yet before worker runs, and no "Started playbook" feed line
    let block_count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityBlock""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(block_count, 0);
    let feed = w.feed_lines(case_id).await?;
    assert!(
        !feed.iter().any(|(_, md)| md.contains("Started playbook")),
        "one-step run must not post Started playbook: {feed:?}"
    );

    // Duplicate unfinished one-step block for same case+address is refused
    let (dup_status, dup_body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({ "securityCaseId": case_id, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(dup_status, StatusCode::BAD_REQUEST);
    assert_eq!(
        dup_body["message"],
        "Block the address is already waiting or running for 35.205.11.131 on this case. Wait for it to finish, or cancel it first."
    );

    // ProjectOwner (Dan) and ProjectAdmin (Eve) also skip containment approval
    let (dan_status, dan_body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.dan,
            "dan@acme.example.com",
            "Dan Okafor",
            &json!({ "securityCaseId": case_id, "value": "198.51.100.41" }),
        )
        .await?;
    assert_eq!(dan_status, StatusCode::OK, "{dan_body}");
    assert_eq!(dan_body["needsApproval"], json!(false));

    let (eve_status, eve_body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.eve,
            "eve@acme.example.com",
            "Eve Park",
            &json!({ "securityCaseId": case_id, "value": "198.51.100.42" }),
        )
        .await?;
    assert_eq!(eve_status, StatusCode::OK, "{eve_body}");
    assert_eq!(eve_body["needsApproval"], json!(false));

    // Ben (SecurityMember) starts a 7-day Block -> needsApproval: true, no approvalTurnedOff
    let (ben_status, ben_body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ben,
            "ben@acme.example.com",
            "Ben Ito",
            &json!({
                "securityCaseId": case_id,
                "value": "198.51.100.44",
                "blockAction": "Block",
                "duration": "SevenDays",
            }),
        )
        .await?;
    assert_eq!(ben_status, StatusCode::OK, "{ben_body}");
    assert_eq!(ben_body["needsApproval"], json!(true));
    let ben_run_id = Uuid::parse_str(ben_body["runId"].as_str().ok_or("ben runId")?)?;

    let (_, ben_steps, _, _) = w.run_row(ben_run_id).await?;
    assert_eq!(ben_steps[0]["requiresApproval"], json!(true));
    assert!(ben_steps[0].get("approvalTurnedOff").is_none());

    // Run queued jobs: Ana/Dan/Eve execute immediately; Ben's pauses in Waiting for Approval!
    assert_eq!(w.run_queued_playbooks().await?, 4);

    let (ana_status, _, ana_results, ana_err) = w.run_row(ana_run_id).await?;
    assert_eq!(ana_status, "Succeeded", "err={ana_err:?} res={ana_results}");
    assert_eq!(ana_results[0]["targets"][0]["state"], "Done");
    assert!(
        ana_results[0]["targets"][0]["detail"].as_str().is_some_and(
            |d| d.contains("challenged until someone lifts it, enforced at Cloudflare")
        ),
        "{ana_results}"
    );
    // Verify Ana's block in DB has expiresAt = NULL, action = Challenge, createdByUserId = Ana
    let (action, source, expires, created_by): (
        String,
        String,
        Option<chrono::DateTime<Utc>>,
        Option<Uuid>,
    ) = sqlx::query_as(
        r#"SELECT "action", "source", "expiresAt", "createdByUserId"
           FROM "SecurityBlock" WHERE "value" = '35.205.11.131' AND "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(action, "Challenge");
    assert_eq!(source, "Person");
    assert_eq!(expires, None);
    assert_eq!(created_by, Some(w.ana));

    // Ben's run is Waiting for Approval
    let (ben_run_status, _, _, _) = w.run_row(ben_run_id).await?;
    assert_eq!(ben_run_status, "Waiting for Approval");

    // Self-approval by Ben is refused!
    let (self_status, self_body) = w
        .post_as_user(
            &format!("/api/security-playbook-run/{ben_run_id}/approve"),
            w.ben,
            "ben@acme.example.com",
            "Ben Ito",
            &json!({}),
        )
        .await?;
    assert_eq!(self_status, StatusCode::BAD_REQUEST, "{self_body}");
    assert_eq!(
        self_body["message"],
        "You started this run, so someone else must approve its steps."
    );

    // Ana approves Ben's run -> queued -> worker creates the block as Ben's (Person, 7 days)
    let (app_status, app_body) = w
        .post_as_user(
            &format!("/api/security-playbook-run/{ben_run_id}/approve"),
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({}),
        )
        .await?;
    assert_eq!(app_status, StatusCode::OK, "{app_body}");
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (ben_final, _, ben_results, _) = w.run_row(ben_run_id).await?;
    assert_eq!(ben_final, "Succeeded");
    assert_eq!(ben_results[0]["targets"][0]["state"], "Done");

    let (ben_source, ben_created_by, ben_expires): (
        String,
        Option<Uuid>,
        Option<chrono::DateTime<Utc>>,
    ) = sqlx::query_as(
        r#"SELECT "source", "createdByUserId", "expiresAt"
           FROM "SecurityBlock" WHERE "value" = '198.51.100.44' AND "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ben_source, "Person");
    assert_eq!(ben_created_by, Some(w.ben));
    assert!(ben_expires.is_some_and(|exp| exp > Utc::now() + ChronoDuration::days(6)));
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 3: POST /api/security-playbook-run/block-campaign with real ClickHouse campaign
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn one_step_block_campaign_discovers_campaign_filters_left_out_and_starts_one_run(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&CH_TABLES).await?);
    let w = setup_world(&pool, Some(ch.clone())).await?;

    // Protected range covering sibling 198.51.100.130
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" ("_id", "version", "projectId", "entityType", "value", "description", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IP Address', '198.51.100.128/26', 'Partners', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;

    // Seed ClickHouse HTTP campaign sharing UA + targetResource across 5 addresses
    for ip in [
        "35.205.11.131",
        "198.51.100.11",
        "198.51.100.12",
        "198.51.100.130",
        "198.51.100.25",
    ] {
        insert_http_event(&ch, w.project, ip, "scanner/9.1", "/wp-login.php", 2).await?;
    }
    // Unrelated IP (different UA + path)
    insert_http_event(&ch, w.project, "8.8.8.8", "curl/8.0", "/healthz", 2).await?;
    // Signed-in user recently authenticated from 198.51.100.25
    insert_signed_in_auth_event(
        &ch,
        w.project,
        "198.51.100.25",
        "alice@acme.example.com",
        24,
    )
    .await?;

    let case1 = w
        .create_case(
            w.project,
            "Campaign case 1",
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;
    let case2 = w
        .create_case(
            w.project,
            "Campaign case 2",
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;

    // SecurityViewer refused with ONE_STEP_BLOCK_REFUSED_MESSAGE
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-campaign",
            w.cara,
            "cara@acme.example.com",
            "Cara Ng",
            &json!({ "securityCaseId": case1, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["message"], ONE_STEP_BLOCK_REFUSED_MESSAGE);

    // 1. Pick specific sibling ["198.51.100.11", "8.8.8.8"] -> keeps only campaign sibling
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-campaign",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({
                "securityCaseId": case1,
                "value": "35.205.11.131",
                "values": ["198.51.100.11", "8.8.8.8"],
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["needsApproval"], json!(false));
    assert_eq!(body["blocking"], json!(["35.205.11.131", "198.51.100.11"]));
    assert_eq!(body["leftOut"], json!([]));
    let run1 = Uuid::parse_str(body["runId"].as_str().ok_or("runId")?)?;
    let (_, _, res1, _) = w.run_row(run1).await?;
    assert_eq!(
        res1[0]["targets"],
        json!([
            { "type": "IP Address", "value": "35.205.11.131", "reason": "On the Case", "state": "Proposed" },
            { "type": "IP Address", "value": "198.51.100.11", "reason": "In the Campaign", "state": "Proposed" },
        ])
    );

    // 2. Empty values on case2 -> blocks all blockable siblings, marks protected & leaves out signed-in
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-campaign",
            w.ben,
            "ben@acme.example.com",
            "Ben Ito",
            &json!({ "securityCaseId": case2, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["needsApproval"], json!(true));
    let blocking: Vec<&str> = body["blocking"]
        .as_array()
        .ok_or("blocking")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(blocking.len(), 3);
    assert!(blocking.contains(&"35.205.11.131"));
    assert!(blocking.contains(&"198.51.100.11"));
    assert!(blocking.contains(&"198.51.100.12"));

    let left_out = body["leftOut"].as_array().ok_or("leftOut")?;
    assert_eq!(left_out.len(), 2, "{left_out:?}");
    let protected_out = left_out
        .iter()
        .find(|c| c["value"] == "198.51.100.130")
        .ok_or("protected leftOut")?;
    assert_eq!(protected_out["standing"], "Protected");
    let signed_in_out = left_out
        .iter()
        .find(|c| c["value"] == "198.51.100.25")
        .ok_or("signed-in leftOut")?;
    assert_eq!(signed_in_out["standing"], "SignedIn");
    assert_eq!(
        signed_in_out["users"][0]["name"],
        json!("alice@acme.example.com")
    );

    // Verify stored targets include Protected target with detail
    let run2 = Uuid::parse_str(body["runId"].as_str().ok_or("run2")?)?;
    let (_, _, res2, _) = w.run_row(run2).await?;
    let protected_target = res2[0]["targets"]
        .as_array()
        .ok_or("targets")?
        .iter()
        .find(|t| t["value"] == "198.51.100.130")
        .ok_or("protected target")?;
    assert_eq!(protected_target["state"], "Protected");
    assert!(protected_target["detail"]
        .as_str()
        .is_some_and(|d| d.contains("Protected Entities")));

    // 3. Once all blockable addresses are already blocked, campaign block is refused with
    //    NOTHING_LEFT_IN_CAMPAIGN_MESSAGE and writes no new run!
    for ip in ["35.205.11.131", "198.51.100.11", "198.51.100.12"] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" (
                   "_id", "version", "projectId", "indicatorType", "value", "action", "state",
                   "source", "reach", "expiresAt", "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, 'IpAddress', $3, 'Block', 'Active', 'Person', 'Edge', NOW() + INTERVAL '1 day', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(w.project)
        .bind(ip)
        .execute(&pool)
        .await?;
    }
    let case3 = w
        .create_case(
            w.project,
            "All blocked campaign",
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;
    let before_runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityPlaybookRun""#)
        .fetch_one(&pool)
        .await?;
    let (status, body) = w
        .post_as_user(
            "/api/security-playbook-run/block-campaign",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({ "securityCaseId": case3, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], NOTHING_LEFT_IN_CAMPAIGN_MESSAGE);
    let after_runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityPlaybookRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(before_runs, after_runs);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 4: Block Address playbook step — Cloudflare, covering CIDR, Firewall Feed, unenforced
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn block_address_step_enforces_on_cloudflare_feed_and_fails_when_unenforced() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool, None).await?;

    let approved_step = |action: &str, duration: &str| {
        json!([{
            "id": "block-step",
            "action": "Block Address",
            "config": { "blockAction": action, "duration": duration },
            "requiresApproval": false,
            "approvalTurnedOff": { "byUserId": w.ana, "at": Utc::now().to_rfc3339() },
        }])
    };

    // Subcase A: No edge destinations (only Microsoft Defender endpoint destination) ->
    // block is written on blocklist, Defender is skipped for Edge reach, step fails with
    // NOT_ENFORCED_ANYWHERE_ERROR!
    w.add_defender_connection().await?;
    let case_unenforced = w
        .create_case_grouped(
            w.project,
            "Unenforced scanner",
            Some("entity:35.205.11.131"),
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;
    let pb_unenforced = w
        .insert_playbook("Edge Block", approved_step("Block", "OneDay"))
        .await?;
    w.drain_jobs("").await?;
    let run_unenforced = w
        .start_playbook_as_ana(case_unenforced, pb_unenforced)
        .await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status, _, results, error) = w.run_row(run_unenforced).await?;
    assert_eq!(status, "Failed");
    assert_eq!(
        error.as_deref(),
        Some(format!("Step 1 (Block the address) failed: {NOT_ENFORCED_ANYWHERE_ERROR}").as_str())
    );
    assert_eq!(results[0]["targets"][0]["state"], "Done");
    assert!(
        results[0]["targets"][0]["detail"]
            .as_str()
            .is_some_and(|d| d.ends_with(", but nothing enforces your blocklist")),
        "{results}"
    );
    // Block IS recorded in SecurityBlock, and zero enforcements were sent to Defender!
    let (block_id, source, reason, reach): (Uuid, String, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "_id", "source", "reason", "reach"
               FROM "SecurityBlock" WHERE "value" = '35.205.11.131' AND "projectId" = $1"#,
        )
        .bind(w.project)
        .fetch_one(&pool)
        .await?;
    assert_eq!(source, "Playbook");
    assert_eq!(reason.as_deref(), Some("Unenforced scanner"));
    assert_eq!(reach.as_deref(), Some("Edge"));
    let enf_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityBlockEnforcement" WHERE "securityBlockId" = $1"#,
    )
    .bind(block_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        enf_count, 0,
        "endpoint Defender must not enforce Edge block"
    );

    // Subcase B: Firewall Feed (unconfirmed servedValues -> Pending -> step succeeds as "being applied at")
    w.add_firewall_feed("Edge Firewall", json!([])).await?;
    let case_feed = w
        .create_case_grouped(
            w.project,
            "Feed scanner",
            Some("entity:198.51.100.60"),
            json!([ip_entity("198.51.100.60")]),
        )
        .await?;
    w.drain_jobs("").await?;
    let run_feed = w.start_playbook_as_ana(case_feed, pb_unenforced).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(run_feed).await?;
    assert_eq!(status, "Succeeded");
    assert!(
        results[0]["targets"][0]["detail"]
            .as_str()
            .is_some_and(|d| d.contains("being applied at Edge Firewall")),
        "{results}"
    );

    // Subcase C: Live mock Cloudflare HTTP server -> Applied -> "enforced at Cloudflare" + timeline!
    sqlx::query(r#"DELETE FROM "SecurityBlocklistFeed" WHERE "projectId" = $1"#)
        .bind(w.project)
        .execute(&pool)
        .await?;
    let cf = spawn_mock_cloudflare().await?;
    w.add_cloudflare_connection(&cf.base_url).await?;
    let case_cf = w
        .create_case_grouped(
            w.project,
            "Cloudflare brute force",
            Some("entity:198.51.100.70"),
            json!([ip_entity("198.51.100.70")]),
        )
        .await?;
    w.drain_jobs("").await?;
    let run_cf = w.start_playbook_as_ana(case_cf, pb_unenforced).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status, _, results, err) = w.run_row(run_cf).await?;
    assert_eq!(status, "Succeeded", "err={err:?} res={results}");
    assert_eq!(results[0]["targets"][0]["state"], "Done");
    assert!(
        results[0]["targets"][0]["detail"]
            .as_str()
            .is_some_and(|d| d.contains("enforced at Cloudflare")),
        "{results}"
    );

    // Verify Cloudflare received the exact IP list item POST with Bearer token
    let cf_posts = cf.state.posts.lock().clone();
    assert!(
        cf_posts.iter().any(|(auth, list_id, body)| {
            auth == "Bearer cf-secret-token"
                && list_id == "oneuptime_block"
                && body["ip"] == "198.51.100.70"
        }),
        "Cloudflare posts: {cf_posts:?}"
    );
    // Verify case timeline has both the blocklist line and the playbook step line
    let feed = w.feed_lines(case_cf).await?;
    assert!(
        feed.iter()
            .any(|(kind, md)| kind == "ResponseAction" && md.contains("198.51.100.70")),
        "missing response action feed line: {feed:?}"
    );

    // Subcase D: Covering CIDR range already active -> AlreadyDone without creating a 2nd block
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "source", "reach", "expiresAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpRange', '192.0.2.0/24', 'Block', 'Active', 'Person', 'Edge', NOW() + INTERVAL '1 day', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;
    let case_cov = w
        .create_case_grouped(
            w.project,
            "Covered scanner",
            Some("entity:192.0.2.50"),
            json!([ip_entity("192.0.2.50")]),
        )
        .await?;
    w.drain_jobs("").await?;
    let run_cov = w.start_playbook_as_ana(case_cov, pb_unenforced).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(run_cov).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["targets"][0]["state"], "Already Done");
    assert_eq!(
        results[0]["targets"][0]["detail"],
        "already blocked (covered by 192.0.2.0/24)"
    );
    let exact_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityBlock" WHERE "value" = '192.0.2.50' AND "projectId" = $1"#,
    )
    .bind(w.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(exact_count, 0);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 5: Private/claimed/protected filtering & unvouched proxy approval rule (#11389)
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn block_address_step_skips_private_claimed_protected_and_waits_for_unvouched_proxy(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool, None).await?;
    let cf = spawn_mock_cloudflare().await?;
    w.add_cloudflare_connection(&cf.base_url).await?;

    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" ("_id", "version", "projectId", "entityType", "value", "description", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'IP Address', '198.51.100.128/26', 'Partners', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project)
    .execute(&pool)
    .await?;

    let pb = w
        .insert_playbook(
            "Auto Block",
            json!([{
                "id": "block",
                "action": "Block Address",
                "config": { "blockAction": "Block", "duration": "OneDay" },
                "requiresApproval": false,
                "approvalTurnedOff": { "byUserId": w.ana, "at": Utc::now().to_rfc3339() },
            }]),
        )
        .await?;

    // Subcase A: Only private + claimed-only + protected -> step Skipped cleanly
    let skip_case = w
        .create_case(
            w.project,
            "Nothing blockable",
            json!([
                ip_entity("10.0.0.9"),
                ip_entity("198.51.100.88"),
                ip_entity("198.51.100.130"),
            ]),
        )
        .await?;
    w.insert_detection(
        skip_case,
        "198.51.100.130",
        json!([ip_entity("198.51.100.88"), ip_entity("198.51.100.130")]),
        Some(json!({ "events": [claimed_event("198.51.100.130", "198.51.100.88")] })),
    )
    .await?;
    w.drain_jobs("").await?;
    let skip_run = w.start_playbook_as_ana(skip_case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(skip_run).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["status"], "Skipped");
    assert_eq!(
        results[0]["message"],
        "No address to act on: `198.51.100.130` is protected (matches 198.51.100.128/26)."
    );

    // Subcase B: Unvouched proxy (#11389) — private hop 10.0.1.57 not in securityTrustedProxies
    let proxy_case = w
        .create_case(
            w.project,
            "Forwarded attack",
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;
    w.insert_detection(
        proxy_case,
        "35.205.11.131",
        json!([ip_entity("35.205.11.131")]),
        Some(json!({
            "events": [{
                "eventUid": Uuid::new_v4().to_string(),
                "time": (Utc::now() - ChronoDuration::minutes(2)).to_rfc3339(),
                "principalIp": "35.205.11.131",
                "attributes": {
                    "oneuptime.request.client_address_trust": "trusted-proxy",
                    "oneuptime.request.forwarded_by": "10.0.1.57",
                },
            }]
        })),
    )
    .await?;
    w.drain_jobs("").await?;

    // Full playbook with approvalTurnedOff STILL pauses in Waiting for Approval!
    let wait_run = w.start_playbook_as_ana(proxy_case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(wait_run).await?;
    assert_eq!(status, "Waiting for Approval");
    assert_eq!(results[0]["targets"][0]["unvouchedProxy"], "10.0.1.57");

    // Ana's own one-step block from the case (isPersonsOwnPick) does NOT wait for approval!
    let (one_status, one_body) = w
        .post_as_user(
            "/api/security-playbook-run/block-address",
            w.ana,
            "ana@acme.example.com",
            "Ana Lee",
            &json!({ "securityCaseId": proxy_case, "value": "35.205.11.131" }),
        )
        .await?;
    assert_eq!(one_status, StatusCode::OK, "{one_body}");
    let one_run = Uuid::parse_str(one_body["runId"].as_str().ok_or("one_run")?)?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, res, err) = w.run_row(one_run).await?;
    assert_eq!(status, "Succeeded", "err={err:?} res={res}");

    // Now vouch for 10.0.1.57 in Project.securityTrustedProxies -> playbook runs without waiting!
    sqlx::query(r#"UPDATE "Project" SET "securityTrustedProxies" = '10.0.1.57' WHERE "_id" = $1"#)
        .bind(w.project)
        .execute(&pool)
        .await?;
    let vouched_case = w
        .create_case(
            w.project,
            "Vouched forwarded attack",
            json!([ip_entity("198.51.100.91")]),
        )
        .await?;
    w.insert_detection(
        vouched_case,
        "198.51.100.91",
        json!([ip_entity("198.51.100.91")]),
        Some(json!({
            "events": [{
                "eventUid": Uuid::new_v4().to_string(),
                "time": (Utc::now() - ChronoDuration::minutes(2)).to_rfc3339(),
                "principalIp": "198.51.100.91",
                "attributes": {
                    "oneuptime.request.client_address_trust": "trusted-proxy",
                    "oneuptime.request.forwarded_by": "10.0.1.57",
                },
            }]
        })),
    )
    .await?;
    w.drain_jobs("").await?;
    let vouched_run = w.start_playbook_as_ana(vouched_case, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(vouched_run).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["targets"][0]["state"], "Done");
    assert!(results[0]["targets"][0].get("unvouchedProxy").is_none());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 6: Lift Address Block step — exact lift, missing block, and covering range left alone
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn lift_address_block_step_lifts_exact_block_handles_missing_and_leaves_range_alone(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool, None).await?;

    let pb = w
        .insert_playbook(
            "Clean Up Blocks",
            json!([{
                "id": "lift",
                "action": "Lift Address Block",
                "config": {},
            }]),
        )
        .await?;

    // Subcase A: Active exact block -> lifted with liftReason and case timeline entry
    let case_exact = w
        .create_case_grouped(
            w.project,
            "False positive",
            Some("entity:35.205.11.131"),
            json!([ip_entity("35.205.11.131")]),
        )
        .await?;
    let exact_block_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "source", "reach", "securityCaseId", "expiresAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpAddress', '35.205.11.131', 'Block', 'Active', 'Playbook', 'Edge', $3, NOW() + INTERVAL '1 day', NOW(), NOW())"#,
    )
    .bind(exact_block_id)
    .bind(w.project)
    .bind(case_exact)
    .execute(&pool)
    .await?;

    w.drain_jobs("").await?;
    let run_exact = w.start_playbook_as_ana(case_exact, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(run_exact).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["targets"][0]["state"], "Done");
    assert_eq!(results[0]["targets"][0]["detail"], "lifted");

    let (state, lift_reason): (String, Option<String>) =
        sqlx::query_as(r#"SELECT "state", "liftReason" FROM "SecurityBlock" WHERE "_id" = $1"#)
            .bind(exact_block_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(state, "Lifted");
    assert_eq!(
        lift_reason.as_deref(),
        Some("Lifted by playbook Clean Up Blocks.")
    );
    let feed = w.feed_lines(case_exact).await?;
    assert!(
        feed.iter()
            .any(|(kind, md)| kind == "ResponseAction"
                && md.contains("Lift the block on the address")),
        "missing lift feed line: {feed:?}"
    );

    // Subcase B: No active block -> AlreadyDone ("not blocked"), step succeeds
    w.drain_jobs("").await?;
    let run_missing = w.start_playbook_as_ana(case_exact, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(run_missing).await?;
    assert_eq!(status, "Succeeded");
    assert_eq!(results[0]["targets"][0]["state"], "Already Done");
    assert_eq!(results[0]["targets"][0]["detail"], "not blocked");

    // Subcase C: Covered by CIDR range 192.0.2.0/24 -> leaves range Active, fails target
    let range_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "source", "reach", "expiresAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'IpRange', '192.0.2.0/24', 'Block', 'Active', 'Person', 'Edge', NOW() + INTERVAL '1 day', NOW(), NOW())"#,
    )
    .bind(range_id)
    .bind(w.project)
    .execute(&pool)
    .await?;
    let case_range = w
        .create_case_grouped(
            w.project,
            "Inside range",
            Some("entity:192.0.2.50"),
            json!([ip_entity("192.0.2.50")]),
        )
        .await?;
    w.drain_jobs("").await?;
    let run_range = w.start_playbook_as_ana(case_range, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, _) = w.run_row(run_range).await?;
    assert_eq!(status, "Failed");
    assert_eq!(results[0]["targets"][0]["state"], "Failed");
    assert_eq!(
        results[0]["targets"][0]["detail"],
        "blocked by the range 192.0.2.0/24, which this step leaves alone: lift it on the Blocklist"
    );
    let range_state: String =
        sqlx::query_scalar(r#"SELECT "state" FROM "SecurityBlock" WHERE "_id" = $1"#)
            .bind(range_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        range_state, "Active",
        "covering CIDR range must not be lifted"
    );

    // Subcase D (#21241): Expired-but-still-Active Edge row alongside in-force Everywhere row
    // must still lift the live Everywhere block instead of returning AlreadyDone.
    let expired_edge_id = Uuid::new_v4();
    let live_everywhere_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "source", "reach", "expiresAt", "createdAt", "updatedAt"
           ) VALUES
               ($1, 1, $3, 'IpAddress', '198.51.100.88', 'Block', 'Active', 'Person', 'Edge', NOW() - INTERVAL '1 hour', NOW() - INTERVAL '2 hours', NOW() - INTERVAL '2 hours'),
               ($2, 1, $3, 'IpAddress', '198.51.100.88', 'Block', 'Active', 'Person', 'Everywhere', NOW() + INTERVAL '1 day', NOW(), NOW())"#,
    )
    .bind(expired_edge_id)
    .bind(live_everywhere_id)
    .bind(w.project)
    .execute(&pool)
    .await?;
    let case_mixed_reach = w
        .create_case_grouped(
            w.project,
            "Expired edge + active everywhere",
            Some("entity:198.51.100.88"),
            json!([ip_entity("198.51.100.88")]),
        )
        .await?;
    w.drain_jobs("").await?;
    let run_mixed = w.start_playbook_as_ana(case_mixed_reach, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, err) = w.run_row(run_mixed).await?;
    assert_eq!(status, "Succeeded", "err={err:?} res={results}");
    assert_eq!(results[0]["targets"][0]["state"], "Done");
    assert_eq!(results[0]["targets"][0]["detail"], "lifted");
    let (edge_state, everywhere_state): (String, String) = sqlx::query_as(
        r#"SELECT
               (SELECT "state" FROM "SecurityBlock" WHERE "_id" = $1),
               (SELECT "state" FROM "SecurityBlock" WHERE "_id" = $2)"#,
    )
    .bind(expired_edge_id)
    .bind(live_everywhere_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(edge_state, "Active", "already-expired row left untouched");
    assert_eq!(
        everywhere_state, "Lifted",
        "in-force Everywhere block must be lifted even when an expired Edge row exists"
    );

    // Subcase E (#21241): Both Edge and Everywhere active blocks for the same IP are both lifted.
    let active_edge_id = Uuid::new_v4();
    let active_everywhere_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "indicatorType", "value", "action", "state",
               "source", "reach", "expiresAt", "createdAt", "updatedAt"
           ) VALUES
               ($1, 1, $3, 'IpAddress', '198.51.100.89', 'Block', 'Active', 'Person', 'Edge', NOW() + INTERVAL '1 day', NOW(), NOW()),
               ($2, 1, $3, 'IpAddress', '198.51.100.89', 'Block', 'Active', 'Person', 'Everywhere', NOW() + INTERVAL '1 day', NOW(), NOW())"#,
    )
    .bind(active_edge_id)
    .bind(active_everywhere_id)
    .bind(w.project)
    .execute(&pool)
    .await?;
    let case_both_reaches = w
        .create_case_grouped(
            w.project,
            "Active edge + active everywhere",
            Some("entity:198.51.100.89"),
            json!([ip_entity("198.51.100.89")]),
        )
        .await?;
    w.drain_jobs("").await?;
    let run_both = w.start_playbook_as_ana(case_both_reaches, pb).await?;
    assert_eq!(w.run_queued_playbooks().await?, 1);
    let (status, _, results, err) = w.run_row(run_both).await?;
    assert_eq!(status, "Succeeded", "err={err:?} res={results}");
    assert_eq!(results[0]["targets"][0]["state"], "Done");
    assert_eq!(results[0]["targets"][0]["detail"], "lifted");
    let (both_edge, both_everywhere): (String, String) = sqlx::query_as(
        r#"SELECT
               (SELECT "state" FROM "SecurityBlock" WHERE "_id" = $1),
               (SELECT "state" FROM "SecurityBlock" WHERE "_id" = $2)"#,
    )
    .bind(active_edge_id)
    .bind(active_everywhere_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(both_edge, "Lifted");
    assert_eq!(both_everywhere, "Lifted");

    // Subcase F: Non-address target -> NotFound ("not an address the blocklist holds")
    let not_addr = lift_one(
        &w.deps,
        w.project,
        "not-an-ip-address",
        &InteractionProps::root(),
        None,
        None,
    )
    .await;
    assert_eq!(not_addr.state, TargetState::NotFound);
    assert_eq!(not_addr.detail, "not an address the blocklist holds");
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Test 7: Automatic response one-step block records policy action and writes its own line
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn automatic_response_block_step_records_policy_action_and_writes_own_line() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = setup_world(&pool, None).await?;
    let cf = spawn_mock_cloudflare().await?;
    w.add_cloudflare_connection(&cf.base_url).await?;

    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponsePolicy" (
               "_id", "version", "projectId", "name", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Scanners', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(w.project)
    .execute(&pool)
    .await?;

    let case_id = w
        .create_case(
            w.project,
            "Path scanner",
            json!([ip_entity("198.51.100.77")]),
        )
        .await?;

    w.drain_jobs("").await?;
    let created_run = start_one_step_run(
        &w.service,
        &OneStepRunRequest {
            project_id: w.project,
            security_case_id: case_id,
            user_id: None,
            automatic_response_policy_id: Some(policy_id),
            policy_name: Some("Scanners".to_string()),
            step: json!({
                "id": "auto-block",
                "action": "Block Address",
                "config": { "blockAction": "Challenge", "duration": "OneHour" },
                "requiresApproval": false,
                "approvalTurnedOff": { "byUserId": w.ana, "at": Utc::now().to_rfc3339() },
            }),
            targets: vec![json!({
                "type": "IP Address",
                "value": "198.51.100.77",
                "reason": "On the Case",
                "state": "Proposed",
            })],
        },
    )
    .await?;
    let run_id = created_run
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or("auto run id")?;

    let action_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponseAction" (
               "_id", "version", "projectId", "securityAutomaticResponsePolicyId",
               "policyName", "securityCaseId", "value", "outcome", "isTrialRun",
               "blockAction", "duration", "priorBlockCount", "firstRequestAt",
               "securityPlaybookRunId", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'Scanners', $4, '198.51.100.77', 'Blocked', FALSE,
               'Challenge', 'OneHour', 0, NOW() - INTERVAL '1 minute', $5, NOW(), NOW()
           )"#,
    )
    .bind(action_id)
    .bind(w.project)
    .bind(policy_id)
    .bind(case_id)
    .bind(run_id)
    .execute(&pool)
    .await?;

    assert_eq!(w.run_queued_playbooks().await?, 1);

    let (status, _, results, err) = w.run_row(run_id).await?;
    assert_eq!(status, "Succeeded", "err={err:?} res={results}");
    assert_eq!(results[0]["targets"][0]["state"], "Done");

    // Verify block metadata + Cloudflare managed_challenge
    let (block_id, source, fallback, block_policy): (Uuid, String, bool, Option<Uuid>) =
        sqlx::query_as(
            r#"SELECT "_id", "source", COALESCE("challengeFallsBackToBlock", FALSE), "securityAutomaticResponsePolicyId"
               FROM "SecurityBlock" WHERE "value" = '198.51.100.77' AND "projectId" = $1"#,
        )
        .bind(w.project)
        .fetch_one(&pool)
        .await?;
    assert_eq!(source, "AutomaticResponse");
    assert!(fallback);
    assert_eq!(block_policy, Some(policy_id));

    let cf_posts = cf.state.posts.lock().clone();
    assert!(
        cf_posts
            .iter()
            .any(|(auth, list_id, b)| auth == "Bearer cf-secret-token"
                && list_id == "oneuptime_challenge"
                && b["ip"] == "198.51.100.77"),
        "{cf_posts:?}"
    );

    // Verify SecurityAutomaticResponseAction recorded the block + appliedAt + enforcedAt
    let (rec_block, applied_at, enforced_at): (
        Option<Uuid>,
        Option<chrono::DateTime<Utc>>,
        Option<Value>,
    ) = sqlx::query_as(
        r#"SELECT "securityBlockId", "appliedAt", "enforcedAt"
           FROM "SecurityAutomaticResponseAction" WHERE "_id" = $1"#,
    )
    .bind(action_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rec_block, Some(block_id));
    assert!(applied_at.is_some());
    assert_eq!(
        enforced_at,
        Some(json!({ "destinations": [{ "name": "Cloudflare", "heldAsBlock": false }] }))
    );

    // Verify the case timeline got the policy's own line and did NOT duplicate the generic step line
    let feed = w.feed_lines(case_id).await?;
    assert!(
        feed.iter()
            .any(|(kind, md)| kind == "ResponseAction" && md.contains("Scanners")),
        "missing policy line: {feed:?}"
    );
    assert!(
        !feed
            .iter()
            .any(|(_, md)| md.contains("Block the address: done for")),
        "must not double-post generic step line when policy wrote its own: {feed:?}"
    );
    Ok(())
}
