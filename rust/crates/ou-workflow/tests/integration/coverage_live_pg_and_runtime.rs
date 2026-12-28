//! Comprehensive behavioral coverage for live PG/Valkey/HTTP workflow infrastructure:
//! - `live_integration.rs` (Slack, Teams, Discord, Mattermost, Telegram, Email, SMS, Call, Webhook, PgWorkspaceAuthLoader, ProjectSendChecks)
//! - `run_as.rs` (`assert_may_give`, `assert_may_act`, `resolve_for_run`, `record_run_as_given`, person & API key givers)
//! - `approval_storage.rs` (`PgApprovalStorage` and `ValkeyApprovalStorage`)
//! - `worker_executor.rs` (`WorkflowJobExecutor` payload parsing, `register_on`, timeout & schedule handlers)
//! - `oauth2_token.rs` (`Debug` redaction, RFC 6749 error hints, live HTTP transport & HTML excerpts)
//! - `run_queue.rs` & `builder/lint.rs`

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::State as AxumState;
use axum::http::{header, StatusCode};
use axum::routing::any;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use fred::interfaces::KeysInterface as _;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan,
    ResolvedApiKey, SsoCheckStatus, UserSessionClaims,
};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    DbError, InteractionProps, PermissionScope, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
    UserType,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::messaging_push::TelegramClient;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::fake_microsoft::FakeMicrosoft;
use ou_notifications::voice_sms::CallAndSmsGatewayClient;
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::{
    DeadlineReason, InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder,
    JobDeadline,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{InMemoryQueueBackend, WorkerConfig, WorkerRuntime};
use ou_workflow::approval_storage::{
    record_key, ApprovalStorage, PgApprovalStorage, ValkeyApprovalStorage, CACHE_NAMESPACE,
    INDEX_NAMESPACE,
};
use ou_workflow::oauth2_token::{
    build_token_request, parse_token_response, request_token, OAuth2ClientAuthentication,
    OAuth2GrantType, OAuth2TokenHttpResponse, OAuth2TokenRequestConfig, OAuth2TokenResult,
    PinnedTokenTransport,
};
use ou_workflow::principal::RunAsKind;
use ou_workflow::run_as::{
    assert_may_act, assert_may_give, assert_no_global_variables, describe,
    find_global_variable_references, record_run_as_given, resolve_for_run, role_refused_message,
    RunAsAction, RunAsGiver,
};
use ou_workflow::{
    build_teams_workflow_adaptive_card, enqueue_workflow_run, ApprovalRecord, ApprovalStatus,
    EnqueuedWorkflowRun, ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore,
    IntegrationBackend, LiveIntegrationBackend, PgRunQueue, PgWorkspaceAuthLoader, QueuedRun,
    RunQueueError, RunRequest, WorkflowDefinition, WorkflowEngine, WorkflowError, WorkflowGraph,
    WorkflowJobExecutor, WorkflowNode, WorkflowQuotaCache, WorkflowRunAs, WorkspaceAuthLoader,
    WorkspaceAuthRecord, MATTERMOST_MAX_MESSAGE_CHARS, WORKFLOW_RUN_JOB_NAME,
    WORKFLOW_SCHEDULE_JOB_NAME, WORKFLOW_TIMEOUT_JOB_NAME,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct LoopbackDns;

#[async_trait]
impl DnsLookup for LoopbackDns {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

#[derive(Debug)]
struct FailingMail;

#[async_trait]
impl MailTransport for FailingMail {
    fn provider_name(&self) -> &'static str {
        "failing-mail"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Err(EmailError::Transport("smtp refused".to_string()))
    }
}

#[derive(Debug)]
struct StaticWorkspaceAuth(Option<WorkspaceAuthRecord>);

#[async_trait]
impl WorkspaceAuthLoader for StaticWorkspaceAuth {
    async fn load_auth_token(
        &self,
        _project_id: &str,
        _workspace_type: &str,
    ) -> Result<Option<String>, WorkflowError> {
        Ok(self.0.as_ref().map(|r| r.auth_token.clone()))
    }

    async fn load_auth_record(
        &self,
        _project_id: &str,
        _workspace_type: &str,
    ) -> Result<Option<WorkspaceAuthRecord>, WorkflowError> {
        Ok(self.0.clone())
    }
}

#[derive(Clone)]
struct MockHttpState {
    status: Arc<Mutex<StatusCode>>,
    body: Arc<Mutex<String>>,
    seen_paths: Arc<Mutex<Vec<String>>>,
}

async fn start_mock_http(
    status: StatusCode,
    body: &str,
) -> Result<(String, MockHttpState), std::io::Error> {
    let state = MockHttpState {
        status: Arc::new(Mutex::new(status)),
        body: Arc::new(Mutex::new(body.to_string())),
        seen_paths: Arc::new(Mutex::new(Vec::new())),
    };
    let app = Router::new()
        .fallback(any(
            |AxumState(st): AxumState<MockHttpState>, uri: axum::http::Uri| async move {
                st.seen_paths.lock().push(uri.path().to_string());
                let code = *st.status.lock();
                let resp = st.body.lock().clone();
                (code, [(header::CONTENT_TYPE, "application/json")], resp)
            },
        ))
        .with_state(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://127.0.0.1:{port}"), state))
}

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn allow_loopback() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: vec![
            AllowlistEntry::ExactHost("127.0.0.1".to_string()),
            AllowlistEntry::ExactHost("oauth.test".to_string()),
            AllowlistEntry::ExactHost("hook.test".to_string()),
        ],
        ..SsrfPolicy::default()
    }
}

// ============================================================================
// 1. LiveIntegrationBackend coverage (`live_integration.rs`)
// ============================================================================

#[tokio::test]
async fn live_integration_covers_slack_teams_discord_mattermost_telegram_email_sms_call_and_webhook(
) -> TestResult {
    // Formatting helpers & Debug impls
    let card_titled = build_teams_workflow_adaptive_card(Some("Alert"), "Disk 95%");
    assert!(card_titled
        .pointer("/attachments/0/content/body/1")
        .is_some());
    let card_plain = build_teams_workflow_adaptive_card(Some("  "), "Plain");
    assert!(card_plain
        .pointer("/attachments/0/content/body/1")
        .is_none());
    assert_eq!(MATTERMOST_MAX_MESSAGE_CHARS, 16_383);

    let (mock_url, mock_state) = start_mock_http(
        StatusCode::OK,
        r#"{"ok":true,"ts":"1700.1","channel":"C123","channels":[{"id":"C123","name":"ops","is_private":false}],"id":"m-1","result":{"message_id":9}}"#,
    )
    .await?;

    let backend_debug = format!("{:?}", LiveIntegrationBackend::default());
    assert!(backend_debug.contains("LiveIntegrationBackend"));

    let project_id = Uuid::new_v4().to_string();

    // Unsupported component & step-only component via execute_integration
    let bare = LiveIntegrationBackend::new();
    assert!(bare
        .execute_integration("page-users", &project_id, &Map::new())
        .await
        .is_err());
    assert!(bare
        .execute_integration("unknown-component", &project_id, &Map::new())
        .await
        .is_err());

    // Email errors: missing global transport, SMTP auth mismatch, invalid port, SSRF blocked, failing transport
    assert!(bare
        .execute_integration(
            "send-email",
            &project_id,
            &map_of(
                json!({ "to": "a@b.com", "from": "c@d.com", "subject": "S", "email-body": "B" })
            ),
        )
        .await
        .is_err());
    assert!(bare
        .execute_integration(
            "send-email",
            &project_id,
            &map_of(json!({
                "to": "a@b.com",
                "from": "c@d.com",
                "smtp-host": "127.0.0.1",
                "smtp-port": 999999
            })),
        )
        .await
        .is_err());
    let smtp_allowed = LiveIntegrationBackend::new()
        .with_smtp_ssrf_policy(allow_loopback())
        .with_dns_lookup(Arc::new(LoopbackDns))
        .with_mail_transport(Arc::new(FailingMail));
    assert!(smtp_allowed
        .execute_integration(
            "send-email",
            &project_id,
            &map_of(json!({
                "to": "a@b.com",
                "from": "c@d.com",
                "smtp-host": "127.0.0.1",
                "smtp-port": "587",
                "smtp-username": "only-user",
                "secure": "true"
            })),
        )
        .await
        .is_err());
    assert!(smtp_allowed
        .execute_integration(
            "send-email",
            &project_id,
            &map_of(json!({ "to": "a@b.com", "from": "c@d.com" })),
        )
        .await
        .is_err());
    assert!(bare
        .execute_integration(
            "send-email",
            &project_id,
            &map_of(json!({ "to": "a@b.com", "from": "c@d.com", "smtp-host": "127.0.0.1" })),
        )
        .await
        .is_err());

    // SMS & Call: unconfigured -> err; gateway ok -> ok; gateway 500 -> err
    assert!(bare
        .execute_integration(
            "send-sms",
            &project_id,
            &map_of(json!({ "to": "+15551234567", "message": "hi" })),
        )
        .await
        .is_err());
    assert!(bare
        .execute_integration(
            "make-call",
            &project_id,
            &map_of(json!({ "to": "+15551234567", "message": "hi" })),
        )
        .await
        .is_err());

    let microsoft = FakeMicrosoft::start().await?;
    microsoft.answers(
        "/v1.0/teams/team-1/channels",
        json!({
            "value": [
                { "id": "19:chan-ops@thread.tacv2", "displayName": "Ops Alerts" }
            ]
        }),
    );
    let gw_backend = LiveIntegrationBackend::new()
        .with_gateway_client(Arc::new(CallAndSmsGatewayClient::new(
            format!("{mock_url}/gw"),
            "gw-secret",
        )))
        .with_slack_client(Arc::new(SlackClient::new(&mock_url, false)))
        .with_teams_client(Arc::new(microsoft.client()))
        .with_teams_app(FakeMicrosoft::app())
        .with_telegram_client(Arc::new(TelegramClient::new(&mock_url)))
        .with_ssrf_policy(allow_loopback())
        .with_dns_lookup(Arc::new(LoopbackDns))
        .with_enforce_provider_hosts(false)
        .with_webhook_retry_delays([Duration::from_millis(1), Duration::from_millis(1)])
        .with_workspace_auth_loader(Arc::new(StaticWorkspaceAuth(Some(WorkspaceAuthRecord {
            auth_token: "xoxb-test-token".to_string(),
            auth_token_expires_at: None,
            workspace_project_id: Some("tenant-1".to_string()),
            misc_data: Some(json!({
                "serviceUrl": mock_url,
                "availableTeams": {
                    "team-1": { "id": "team-1", "name": "Platform" }
                }
            })),
        }))));

    let sms_ok = gw_backend
        .execute_integration(
            "send-sms",
            &project_id,
            &map_of(json!({ "to": "+15551234567", "message": "Alert!" })),
        )
        .await?;
    assert_eq!(sms_ok.get("delivered"), Some(&json!(true)));

    let call_ok = gw_backend
        .execute_integration(
            "make-call",
            &project_id,
            &map_of(json!({ "to": "+15551234567", "message": "Wake up!" })),
        )
        .await?;
    assert_eq!(call_ok.get("delivered"), Some(&json!(true)));

    // Slack connected workspace channel + empty channel + webhook + missing target + strict host refusal
    let slack_ok = gw_backend
        .execute_integration(
            "slack-send-message-to-channel",
            &project_id,
            &map_of(json!({ "channel-name": "#ops", "text": "Hello Slack" })),
        )
        .await?;
    assert_eq!(slack_ok.get("delivered"), Some(&json!(true)));
    assert!(gw_backend
        .execute_integration(
            "slack-send-message-to-channel",
            &project_id,
            &map_of(json!({ "channel-name": "###", "text": "x" })),
        )
        .await
        .is_err());
    assert!(gw_backend
        .execute_integration(
            "slack-send-message-to-channel",
            &project_id,
            &map_of(json!({ "text": "missing target" })),
        )
        .await
        .is_err());
    assert!(bare
        .execute_integration(
            "slack-send-message-to-channel",
            &project_id,
            &map_of(json!({ "channel-name": "#ops", "text": "no auth" })),
        )
        .await
        .is_err());
    assert!(bare
        .execute_integration(
            "slack-send-message-to-channel",
            &project_id,
            &map_of(json!({ "webhook-url": "https://evil.example/hook", "text": "bad host" })),
        )
        .await
        .is_err());

    // Teams connected workspace (both by displayName via Graph and direct `19:` ID), unknown channel, missing auth, webhook
    let teams_by_name = gw_backend
        .execute_integration(
            "microsoft-teams-send-message-to-channel",
            &project_id,
            &map_of(json!({ "channel-name": "Ops Alerts", "title": "Inc", "text": "Hello Teams" })),
        )
        .await?;
    assert_eq!(teams_by_name.get("delivered"), Some(&json!(true)));
    assert_eq!(
        teams_by_name.get("channel"),
        Some(&json!("19:chan-ops@thread.tacv2"))
    );
    assert!(microsoft
        .reads()
        .contains(&"/v1.0/teams/team-1/channels".to_string()));

    let teams_direct = gw_backend
        .execute_integration(
            "microsoft-teams-send-message-to-channel",
            &project_id,
            &map_of(json!({ "channel-id": "19:direct@thread.tacv2", "text": "Direct" })),
        )
        .await?;
    assert_eq!(teams_direct.get("delivered"), Some(&json!(true)));

    assert!(gw_backend
        .execute_integration(
            "microsoft-teams-send-message-to-channel",
            &project_id,
            &map_of(json!({ "channel-name": "UnknownChannel", "text": "x" })),
        )
        .await
        .is_err());
    assert!(bare
        .execute_integration(
            "microsoft-teams-send-message-to-channel",
            &project_id,
            &map_of(json!({ "channel-name": "General", "text": "no auth" })),
        )
        .await
        .is_err());
    let teams_hook = gw_backend
        .execute_integration(
            "microsoft-teams-send-message-to-channel",
            &project_id,
            &map_of(
                json!({ "webhook-url": format!("{mock_url}/teams"), "title": "T", "text": "Hi" }),
            ),
        )
        .await?;
    assert_eq!(teams_hook.get("delivered"), Some(&json!(true)));

    // Discord, Telegram, and signed Webhook (ok + strict host checks + HTTP 500 error)
    let disc_ok = gw_backend
        .execute_integration(
            "discord-send-message-to-channel",
            &project_id,
            &map_of(json!({ "webhook-url": format!("{mock_url}/discord"), "text": "Hi Discord" })),
        )
        .await?;
    assert_eq!(disc_ok.get("delivered"), Some(&json!(true)));
    assert!(bare
        .execute_integration(
            "discord-send-message-to-channel",
            &project_id,
            &map_of(json!({ "webhook-url": "https://evil.example/d", "text": "x" })),
        )
        .await
        .is_err());

    let tg_ok = gw_backend
        .execute_integration(
            "telegram-send-message-to-chat",
            &project_id,
            &map_of(json!({ "bot-token": "123:abc", "chat-id": "456", "text": "Hi TG" })),
        )
        .await?;
    assert_eq!(tg_ok.get("delivered"), Some(&json!(true)));

    let wh_ok = gw_backend
        .execute_integration(
            "send-webhook",
            &project_id,
            &map_of(json!({
                "url": format!("{mock_url}/wh"),
                "secret": "wh-sec",
                "event-type": "incident.created",
                "payload": { "id": 1 }
            })),
        )
        .await?;
    assert_eq!(wh_ok.get("delivered"), Some(&json!(true)));

    // Switch mock server to HTTP 500 -> verify SMS, Call, and Webhook error handling
    *mock_state.status.lock() = StatusCode::INTERNAL_SERVER_ERROR;
    *mock_state.body.lock() = r#"{"error":"upstream failed"}"#.to_string();
    assert!(gw_backend
        .execute_integration(
            "send-sms",
            &project_id,
            &map_of(json!({ "to": "+15551234567", "message": "fail" })),
        )
        .await
        .is_err());
    assert!(gw_backend
        .execute_integration(
            "make-call",
            &project_id,
            &map_of(json!({ "to": "+15551234567", "message": "fail" })),
        )
        .await
        .is_err());
    assert!(gw_backend
        .execute_integration(
            "discord-send-message-to-channel",
            &project_id,
            &map_of(json!({ "webhook-url": format!("{mock_url}/discord"), "text": "fail" })),
        )
        .await
        .is_err());

    Ok(())
}

// ============================================================================
// 2. Live PG: PgWorkspaceAuthLoader, run_as, PgApprovalStorage, ValkeyApprovalStorage
// ============================================================================

#[tokio::test]
async fn live_pg_and_valkey_cover_workspace_auth_run_as_and_approval_storage() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let blocked_user_id = Uuid::new_v4();
    let non_member_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let role_id = Uuid::new_v4();
    let wf_id = Uuid::new_v4();
    let api_key_id = Uuid::new_v4();
    let expired_key_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'WF Cov', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("wf-cov-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;

    for (uid, email, name, blocked) in [
        (user_id, "owner@wf.test", "Owner One", false),
        (blocked_user_id, "blocked@wf.test", "Blocked One", true),
        (non_member_id, "outsider@wf.test", "Outsider", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isBlocked", "version") VALUES ($1, $2, $3, $4, $5, 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(name)
        .bind(format!("user-{uid}"))
        .bind(blocked)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Owners', $3, 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("owners-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;
    for uid in [user_id, blocked_user_id] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, true, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', false, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    // Custom role + permissions
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'IncRole', $3, 1)"#,
    )
    .bind(role_id)
    .bind(project_id)
    .bind(format!("incrole-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRolePermission" ("_id", "projectId", "customRoleId", "permission", "scope", "version")
           VALUES ($1, $2, $3, 'ReadIncident', 'All', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(role_id)
    .execute(&pool)
    .await?;

    // Workflow row for record_run_as_given
    sqlx::query(
        r#"INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "graph", "version")
           VALUES ($1, $2, 'RunAs WF', $3, '{}'::jsonb, 1)"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(format!("runas-wf-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;

    // Active & expired API keys
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "apiKey", "expiresAt", "version")
           VALUES ($1, $2, 'Good Key', $3, $4, $5, 1)"#,
    )
    .bind(api_key_id)
    .bind(project_id)
    .bind(format!("good-key-{}", Uuid::new_v4()))
    .bind(Uuid::new_v4().to_string())
    .bind(Utc::now() + ChronoDuration::days(30))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "projectId", "apiKeyId", "permission", "isBlockPermission", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', false, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(api_key_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "apiKey", "expiresAt", "version")
           VALUES ($1, $2, 'Expired Key', $3, $4, $5, 1)"#,
    )
    .bind(expired_key_id)
    .bind(project_id)
    .bind(format!("exp-key-{}", Uuid::new_v4()))
    .bind(Uuid::new_v4().to_string())
    .bind(Utc::now() - ChronoDuration::days(1))
    .execute(&pool)
    .await?;

    // --- 2a. PgWorkspaceAuthLoader with rotated encryption secret ---
    let old_secret = "old-enc-secret-32-bytes-long-abc";
    let new_secret = "new-enc-secret-32-bytes-long-xyz";
    let cipher = encrypt("xoxb-rotated-secret", old_secret);
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "version")
           VALUES ($1, $2, 'Slack', 'T123', $3, $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(&cipher)
    .bind(json!({ "teamId": "T123" }))
    .execute(&pool)
    .await?;

    let loader = PgWorkspaceAuthLoader::new(pool.clone())
        .with_secrets(new_secret, Some(old_secret.to_string()));
    assert!(format!("{loader:?}").contains("PgWorkspaceAuthLoader"));
    assert_eq!(loader.load_auth_token("not-a-uuid", "Slack").await?, None);
    assert_eq!(
        loader
            .load_auth_token(&project_id.to_string(), "Slack")
            .await?,
        Some("xoxb-rotated-secret".to_string())
    );
    let rec = loader
        .load_auth_record(&project_id.to_string(), "Slack")
        .await?;
    assert_eq!(
        rec.as_ref().map(|r| r.auth_token.as_str()),
        Some("xoxb-rotated-secret")
    );
    assert!(loader
        .load_auth_record("not-a-uuid", "Slack")
        .await?
        .is_none());

    // --- 2b. run_as pure + live PG checks ---
    assert!(role_refused_message("Ops", "EditIncident").contains("Ops"));
    assert!(describe(RunAsKind::ProjectOwner, None).contains("Project"));
    let refs = find_global_variable_references(Some(&json!({
        "nodes": [{ "data": { "arguments": { "a": "{{global.variables.API_KEY}}" } } }]
    })));
    assert_eq!(refs, vec!["API_KEY".to_string()]);
    assert!(assert_no_global_variables(
        RunAsKind::ProjectOwner,
        None,
        Some(&json!({ "nodes": [{ "data": { "arguments": { "a": "{{global.variables.API_KEY}}" } } }] })),
    )
    .is_err());

    let pid_str = project_id.to_string();
    let owner_props = InteractionProps {
        tenant_id: Some(pid_str.clone()),
        user_type: UserType::User,
        user_id: Some(user_id.to_string()),
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![pid_str.clone()],
            global_permissions: vec!["User".to_string()],
        }),
        user_tenant_access_permission: [(
            pid_str.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission {
                    permission: "ProjectOwner".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: Some(PermissionScope::All),
                    team_id: Some(team_id.to_string()),
                    team_name: None,
                }],
                ..UserTenantAccessPermission::default()
            },
        )]
        .into_iter()
        .collect(),
        ..InteractionProps::default()
    };
    let anon_props = InteractionProps::default();

    // assert_may_give: Default, ProjectOwner (allowed & refused), CustomRole (missing/unknown/allowed)
    assert!(
        assert_may_give(&svc, Some(&json!("Default")), None, &pid_str, &owner_props)
            .await?
            .is_none()
    );
    assert!(
        assert_may_give(&svc, Some(&json!("Bogus")), None, &pid_str, &owner_props)
            .await
            .is_err()
    );
    assert!(assert_may_give(
        &svc,
        Some(&json!("ProjectOwner")),
        None,
        &pid_str,
        &owner_props
    )
    .await?
    .is_none());
    assert!(assert_may_give(
        &svc,
        Some(&json!("ProjectOwner")),
        None,
        &pid_str,
        &anon_props
    )
    .await
    .is_err());
    assert!(assert_may_give(
        &svc,
        Some(&json!("CustomRole")),
        None,
        &pid_str,
        &owner_props
    )
    .await
    .is_err());
    assert!(assert_may_give(
        &svc,
        Some(&json!("CustomRole")),
        Some(&Uuid::new_v4().to_string()),
        &pid_str,
        &owner_props
    )
    .await
    .is_err());
    assert!(assert_may_give(
        &svc,
        Some(&json!("CustomRole")),
        Some(&role_id.to_string()),
        &pid_str,
        &owner_props
    )
    .await?
    .is_some());

    // assert_may_act
    assert!(assert_may_act(
        &svc,
        Some(&json!("ProjectOwner")),
        None,
        &pid_str,
        &owner_props,
        RunAsAction::Change
    )
    .await
    .is_ok());
    assert!(assert_may_act(
        &svc,
        Some(&json!("ProjectOwner")),
        None,
        &pid_str,
        &anon_props,
        RunAsAction::Run
    )
    .await
    .is_err());
    assert!(assert_may_act(
        &svc,
        Some(&json!("CustomRole")),
        Some(&Uuid::new_v4().to_string()),
        &pid_str,
        &anon_props,
        RunAsAction::ChangeVariable
    )
    .await
    .is_ok());

    // record_run_as_given
    if let Some(giver) = RunAsGiver::of(&owner_props) {
        record_run_as_given(&pool, &[wf_id.to_string()], &giver).await?;
    }

    // resolve_for_run: Default, unreadable, missing role, missing giver, gone user, non-member, blocked user, valid user, valid API key, expired API key, gone API key
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("Default")),
        None,
        None,
        None
    )
    .await
    .is_ok());
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("BadKind")),
        None,
        None,
        None
    )
    .await
    .is_err());
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("CustomRole")),
        None,
        None,
        None
    )
    .await
    .is_err());
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        None,
        None
    )
    .await
    .is_err());
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        Some(&Uuid::new_v4().to_string()),
        None
    )
    .await
    .is_err());
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        Some(&non_member_id.to_string()),
        None
    )
    .await
    .is_err());
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        Some(&blocked_user_id.to_string()),
        None
    )
    .await
    .is_err());
    let grant_user = resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        Some(&user_id.to_string()),
        None,
    )
    .await?;
    assert_eq!(grant_user.run_as, RunAsKind::ProjectOwner);
    let grant_role = resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("CustomRole")),
        Some(&role_id.to_string()),
        Some(&user_id.to_string()),
        None,
    )
    .await?;
    assert_eq!(grant_role.run_as, RunAsKind::CustomRole);
    let grant_key = resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        None,
        Some(&api_key_id.to_string()),
    )
    .await?;
    assert_eq!(grant_key.run_as, RunAsKind::ProjectOwner);
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        None,
        Some(&expired_key_id.to_string())
    )
    .await
    .is_err());
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("ProjectOwner")),
        None,
        None,
        Some(&Uuid::new_v4().to_string())
    )
    .await
    .is_err());

    // --- 2c. PgApprovalStorage CRUD + CAS + pending IDs ---
    let pg_approvals = PgApprovalStorage::new(pool.clone());
    assert!(format!("{pg_approvals:?}").contains("PgApprovalStorage"));
    let ap_id = Uuid::new_v4().to_string();
    let mut ap_rec = ApprovalRecord {
        approval_id: ap_id.clone(),
        project_id: pid_str.clone(),
        workflow_id: wf_id.to_string(),
        workflow_name: Some("Deploy".to_string()),
        workflow_log_id: Uuid::new_v4().to_string(),
        node_id: "node-ap".to_string(),
        title: "Approve deploy?".to_string(),
        summary: "Prod release".to_string(),
        risk_level: "High".to_string(),
        status: ApprovalStatus::Pending,
        required_approvals: 1,
        received_approvals: 0,
        approver_user_ids: vec![user_id.to_string()],
        requested_by_user_id: Some(user_id.to_string()),
        enforce_separation_of_duties: false,
        plan_fingerprint: "0123456789abcdef".to_string(),
        action_preview: None,
        deep_link_path: None,
        created_at: Utc::now(),
        expires_at: Utc::now() + ChronoDuration::hours(1),
        decided_at: None,
        decided_by_user_id: None,
        decision_reason: None,
        notified_channels: None,
        messages: Vec::new(),
        revision: 1,
        other_fields: Map::new(),
    };
    pg_approvals.put_record(&ap_rec, 300).await?;
    let got = pg_approvals
        .get_entry(&pid_str, &ap_id)
        .await?
        .ok_or("missing pg approval")?;
    assert_eq!(got.record.approval_id, ap_id);
    assert!(
        !pg_approvals
            .compare_and_swap(&pid_str, &ap_id, "wrong-json", &ap_rec, 300)
            .await?
    );
    ap_rec.status = ApprovalStatus::Approved;
    assert!(
        pg_approvals
            .compare_and_swap(&pid_str, &ap_id, &got.raw_json, &ap_rec, 300)
            .await?
    );
    pg_approvals.add_pending_id(&pid_str, &ap_id, 300).await?;
    assert_eq!(
        pg_approvals.get_pending_ids(&pid_str).await?,
        vec![ap_id.clone()]
    );

    // --- 2d. ValkeyApprovalStorage CRUD + CAS + pending IDs + key cleanup ---
    if let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? {
        let vk = ValkeyCacheBackend::connect(&url).await?;
        let vk_approvals = ValkeyApprovalStorage::new(&vk);
        assert!(format!("{vk_approvals:?}").contains("ValkeyApprovalStorage"));
        let vk_proj = format!("wf-cov-vk-{}", Uuid::new_v4());
        let vk_ap = Uuid::new_v4().to_string();
        let mut vk_rec = ap_rec.clone();
        vk_rec.project_id = vk_proj.clone();
        vk_rec.approval_id = vk_ap.clone();
        vk_rec.status = ApprovalStatus::Pending;
        vk_approvals.put_record(&vk_rec, 60).await?;
        let fetched = vk_approvals
            .get_entry(&vk_proj, &vk_ap)
            .await?
            .ok_or("missing valkey approval")?;
        assert!(
            !vk_approvals
                .compare_and_swap(&vk_proj, &vk_ap, "stale", &vk_rec, 60)
                .await?
        );
        vk_rec.status = ApprovalStatus::Approved;
        assert!(
            vk_approvals
                .compare_and_swap(&vk_proj, &vk_ap, &fetched.raw_json, &vk_rec, 60)
                .await?
        );
        vk_approvals.add_pending_id(&vk_proj, &vk_ap, 60).await?;
        assert_eq!(
            vk_approvals.get_pending_ids(&vk_proj).await?,
            vec![vk_ap.clone()]
        );

        // Clean up our unique Valkey keys
        let rec_k = format!("{CACHE_NAMESPACE}-{}", record_key(&vk_proj, &vk_ap));
        let idx_k = format!("{INDEX_NAMESPACE}-{}", vk_proj.to_lowercase());
        let _: i64 = vk.client().del(vec![rec_k, idx_k]).await.unwrap_or(0);
    }

    Ok(())
}

// ============================================================================
// 3. WorkflowJobExecutor & OAuth2 Token Transport (`worker_executor.rs`, `oauth2_token.rs`)
// ============================================================================

#[tokio::test]
async fn worker_executor_and_oauth2_token_cover_parsing_handlers_and_http_errors() -> TestResult {
    // 1. WorkflowJobExecutor payload parsing, Debug, register_on, deadline & handlers
    let store = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let wf_id = Uuid::new_v4().to_string();
    store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: Uuid::new_v4().to_string(),
        name: "Exec Test".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph {
            nodes: vec![WorkflowNode {
                id: "t".to_string(),
                component_id: "manual".to_string(),
                is_trigger: true,
                arguments: Map::new(),
                title: Some("Start".to_string()),
            }],
            edges: Vec::new(),
        },
    });
    let mut engine = WorkflowEngine::in_memory(store, queue);
    engine.config.workflow_timeout_ms = 15_000;
    let exec = Arc::new(WorkflowJobExecutor::new(Arc::new(engine)));
    assert!(format!("{exec:?}").contains("WorkflowJobExecutor"));

    // Parse bare, envelope, snake_case, camelCase, and invalid shapes
    let parsed_env = WorkflowJobExecutor::parse_job_payload(&json!({
        "jobName": WORKFLOW_RUN_JOB_NAME,
        "data": {
            "workflow_id": wf_id,
            "workflow_log_id": "log-1",
            "call_chain": ["parent-1"],
            "run_only_component_id": "t",
            "is_test_run": true,
            "is_dry_run": true,
            "timeout_ms": 5000,
            "started_by_user_id": "u-1",
            "failOnUnresolvedReferences": true,
            "data": { "k": 1 }
        }
    }))?;
    assert_eq!(parsed_env.workflow_id, wf_id);
    assert!(parsed_env.is_test_run);
    assert!(parsed_env.is_dry_run);
    assert!(parsed_env.fail_on_unresolved_references);

    assert!(WorkflowJobExecutor::parse_job_payload(&json!({})).is_err());
    assert!(WorkflowJobExecutor::parse_job_payload(&json!({
        "workflowId": wf_id,
        "resumeState": "not-an-object"
    }))
    .is_err());
    assert!(WorkflowJobExecutor::parse_job_payload(&json!({
        "workflowId": wf_id,
        "callerRunAs": "not-valid"
    }))
    .is_err());

    // register_on + invoke run, timeout, and schedule handlers
    let probe_runner = Arc::new(InMemoryOwnerProbeRunner::new());
    let owner_dispatcher = Arc::new(OwnerNotificationDispatcher::with_default_jobs(probe_runner));
    let runtime = WorkerRuntime::new(
        WorkerConfig::from_env(&EnvSource::new()),
        Arc::new(InMemoryQueueBackend::default()),
        Arc::new(InMemoryCronLeaseStore::default()),
        Arc::new(ou_cache::LocalCacheBackend::new(64)),
        Arc::new(InMemoryProcessRegistry::default()),
        Arc::new(InMemoryRunRecorder::default()),
        owner_dispatcher,
    );
    exec.register_on(&runtime);
    assert!(runtime
        .dictionary()
        .get_handler(WORKFLOW_RUN_JOB_NAME)
        .is_some());
    assert!(runtime
        .dictionary()
        .get_handler(WORKFLOW_TIMEOUT_JOB_NAME)
        .is_some());
    assert!(runtime
        .dictionary()
        .get_handler(WORKFLOW_SCHEDULE_JOB_NAME)
        .is_some());

    // Execute expired deadline -> Timeout error
    let expired_deadline = JobDeadline::with_timeout(Duration::ZERO);
    expired_deadline.end(DeadlineReason::Timeout("expired".to_string()));
    let expired_ctx = WorkerJobContext::new(
        WORKFLOW_RUN_JOB_NAME,
        QueueName::Workflow,
        json!({ "workflowId": wf_id }),
        expired_deadline,
    );
    assert!(exec.run(expired_ctx).await.is_err());

    // Execute live run + timeout sweeper + schedule tick
    let ok_ctx = WorkerJobContext::new(
        WORKFLOW_RUN_JOB_NAME,
        QueueName::Workflow,
        json!({ "workflowId": wf_id }),
        JobDeadline::with_timeout(Duration::from_secs(30)),
    );
    exec.run(ok_ctx.clone()).await?;
    if let Some(h) = runtime.dictionary().get_handler(WORKFLOW_TIMEOUT_JOB_NAME) {
        h.run(ok_ctx.clone()).await?;
    }
    if let Some(h) = runtime.dictionary().get_handler(WORKFLOW_SCHEDULE_JOB_NAME) {
        h.run(ok_ctx).await?;
    }

    // 2. OAuth2 token Debug redaction, all RFC 6749 error hints, HTML excerpt truncation, and live HTTP client
    let cfg = OAuth2TokenRequestConfig {
        grant_type: Some(OAuth2GrantType::ClientCredentials.as_str().to_string()),
        token_url: "https://idp.example.com/oauth/token".to_string(),
        client_id: "cid-1".to_string(),
        client_secret: Some("super-secret-value".to_string()),
        refresh_token: Some("refresh-secret-value".to_string()),
        scope: Some("read write".to_string()),
        additional_parameters: BTreeMap::from([(
            "audience".to_string(),
            "https://api".to_string(),
        )]),
        client_authentication: OAuth2ClientAuthentication::RequestBody,
    };
    let cfg_dbg = format!("{cfg:?}");
    assert!(!cfg_dbg.contains("super-secret-value"));
    assert!(!cfg_dbg.contains("refresh-secret-value"));

    let req = build_token_request(&cfg, Duration::from_secs(10))?;
    let req_dbg = format!("{req:?}");
    assert!(!req_dbg.contains("super-secret-value"));
    assert_eq!(req.field("client_id"), Some("cid-1"));

    let res_sample = OAuth2TokenResult {
        access_token: "live-access-secret".to_string(),
        token_type: Some("Bearer".to_string()),
        expires_at: None,
        refresh_token: Some("new-refresh".to_string()),
        scope: Some("read".to_string()),
    };
    assert!(!format!("{res_sample:?}").contains("live-access-secret"));

    let secrets = [cfg.client_secret.as_deref(), cfg.refresh_token.as_deref()];
    // All RFC 6749 error hints + HTML error excerpt + secret redaction + long excerpt truncation
    for code in [
        "invalid_client",
        "invalid_grant",
        "invalid_scope",
        "unauthorized_client",
        "unsupported_grant_type",
        "invalid_request",
        "server_error",
    ] {
        let err = parse_token_response(
            &OAuth2TokenHttpResponse {
                status: 400,
                body_text: json!({
                    "error": code,
                    "error_description": format!("Failed with super-secret-value {}", "x".repeat(400))
                })
                .to_string(),
                headers: BTreeMap::new(),
            },
            Some(OAuth2GrantType::ClientCredentials),
            Utc::now(),
            &secrets,
        );
        assert!(err.is_err());
        if let Err(e) = err {
            assert!(!e.message.contains("super-secret-value"));
        }
    }
    let html_err = parse_token_response(
        &OAuth2TokenHttpResponse {
            status: 502,
            body_text: format!(
                "<html><body><h1>Bad Gateway</h1><p>{}</p></body></html>",
                "w ".repeat(250)
            ),
            headers: BTreeMap::new(),
        },
        Some(OAuth2GrantType::ClientCredentials),
        Utc::now(),
        &secrets,
    );
    assert!(html_err.is_err());

    // Live PinnedTokenTransport against mock HTTP server (success + HTTP 400 + SSRF blocked)
    let (tok_url, tok_state) = start_mock_http(
        StatusCode::OK,
        r#"{"access_token":"tok-live-1","token_type":"Bearer","expires_in":3600}"#,
    )
    .await?;
    let http_client = PinnedTokenTransport::new(allow_loopback(), "OneUptime-Test/1.0");
    let live_cfg = OAuth2TokenRequestConfig {
        token_url: format!("{tok_url}/token"),
        ..cfg.clone()
    };
    let live_tok =
        request_token(&http_client, &live_cfg, Utc::now(), Duration::from_secs(10)).await?;
    assert_eq!(live_tok.access_token, "tok-live-1");

    *tok_state.status.lock() = StatusCode::UNAUTHORIZED;
    *tok_state.body.lock() = r#"{"error":"invalid_client"}"#.to_string();
    assert!(
        request_token(&http_client, &live_cfg, Utc::now(), Duration::from_secs(10))
            .await
            .is_err()
    );

    let strict_client = PinnedTokenTransport::new(SsrfPolicy::default(), "OneUptime-Test/1.0");
    assert!(request_token(
        &strict_client,
        &live_cfg,
        Utc::now(),
        Duration::from_secs(10)
    )
    .await
    .is_err());

    Ok(())
}

// ============================================================================
// 4. Live PG: PgRunQueue, WorkflowQuotaCache, enqueue_workflow_run, & Label-Scoped RunAs
// ============================================================================

#[derive(Debug)]
struct PlanAwareAuthResolver {
    inner: Arc<InMemoryAuthResolver>,
}

#[async_trait]
impl AuthResolver for PlanAwareAuthResolver {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.inner.is_mcp_oauth_enabled().await
    }
    async fn is_enterprise_edition(&self) -> bool {
        self.inner.is_enterprise_edition().await
    }
    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError> {
        self.inner.verify_mcp_delegation(raw_token).await
    }
    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        self.inner.resolve_api_key(key_uuid).await
    }
    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError> {
        self.inner.resolve_user_session(raw_token).await
    }
    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        self.inner.is_user_blocked(user_id).await
    }
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        self.inner.get_project(project_id).await
    }
    async fn get_current_plan(&self, project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        let proj = self.inner.get_project(project_id).await?;
        Ok(proj.and_then(|p| {
            p.current_plan.map(|plan| ProjectPlan {
                plan,
                is_subscription_unpaid: p.is_subscription_unpaid,
            })
        }))
    }
    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &axum::http::HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        self.inner
            .check_project_sso(user_id, project_id, headers)
            .await
    }
    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        self.inner.get_user_global_permissions(user_id).await
    }
    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        self.inner
            .get_user_tenant_permissions(user_id, project_id)
            .await
    }
    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        self.inner.get_user_team_ids(user_id, project_id).await
    }
}

#[tokio::test]
async fn pg_run_queue_quota_cache_and_run_as_label_scopes() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let pid_str = project_id.to_string();
    let wf_enabled = Uuid::new_v4();
    let wf_archived = Uuid::new_v4();
    let wf_disabled = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let role_id = Uuid::new_v4();
    let perm_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'RQ Cov', $2, 1)"#,
    )
    .bind(project_id)
    .bind(format!("rq-cov-{}", Uuid::new_v4()))
    .execute(&pool)
    .await?;

    for (wid, name, enabled, archived) in [
        (wf_enabled, "Enabled WF", true, false),
        (wf_archived, "Archived WF", true, true),
        (wf_disabled, "Disabled WF", false, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "projectId", "name", "slug", "isEnabled", "isArchived", "graph", "version")
               VALUES ($1, $2, $3, $4, $5, $6, '{}'::jsonb, 1)"#,
        )
        .bind(wid)
        .bind(project_id)
        .bind(name)
        .bind(format!("wf-{wid}"))
        .bind(enabled)
        .bind(archived)
        .execute(&pool)
        .await?;
    }

    let auth = Arc::new(InMemoryAuthResolver::new("jwt-sec"));
    let plan_auth: Arc<dyn AuthResolver> = Arc::new(PlanAwareAuthResolver {
        inner: Arc::clone(&auth),
    });
    let jobs = Arc::new(InMemoryQueueBackend::default());
    let local_cache = Arc::new(LocalCacheBackend::new(64));
    let quota_cache = WorkflowQuotaCache::new(
        local_cache.clone() as Arc<dyn CacheBackend>,
        local_cache.clone() as Arc<dyn AtomicCacheBackend>,
        Duration::from_secs(60),
    );
    assert_eq!(quota_cache.ttl(), Duration::from_secs(60));
    assert!(format!("{quota_cache:?}").contains("WorkflowQuotaCache"));

    let rq = PgRunQueue::new(pool.clone(), Arc::clone(&svc), plan_auth, jobs.clone())
        .with_quota_cache(quota_cache.clone());
    assert!(format!("{rq:?}").contains("PgRunQueue"));

    // 1. NotFound, Archived, TurnedOff
    assert!(matches!(
        rq.add_workflow_to_queue(RunRequest {
            workflow_id: Uuid::new_v4().to_string(),
            return_values: Map::new(),
            record_trigger_chain: Vec::new(),
        })
        .await,
        Err(RunQueueError::NotFound)
    ));
    assert!(matches!(
        rq.add_workflow_to_queue(RunRequest {
            workflow_id: wf_archived.to_string(),
            return_values: Map::new(),
            record_trigger_chain: Vec::new(),
        })
        .await,
        Err(RunQueueError::Archived)
    ));
    assert!(matches!(
        rq.add_workflow_to_queue(RunRequest {
            workflow_id: wf_disabled.to_string(),
            return_values: Map::new(),
            record_trigger_chain: Vec::new(),
        })
        .await,
        Err(RunQueueError::TurnedOff)
    ));

    // 2. ProjectBlocked
    auth.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: true,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    assert!(matches!(
        rq.add_workflow_to_queue(RunRequest {
            workflow_id: wf_enabled.to_string(),
            return_values: Map::new(),
            record_trigger_chain: Vec::new(),
        })
        .await,
        Err(RunQueueError::ProjectBlocked)
    ));

    // 3. Unpaid subscription -> RefusedByPlan
    auth.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: true,
        requires_sso: false,
    });
    assert!(matches!(
        rq.add_workflow_to_queue(RunRequest {
            workflow_id: wf_enabled.to_string(),
            return_values: Map::new(),
            record_trigger_chain: Vec::new(),
        })
        .await?,
        QueuedRun::RefusedByPlan { .. }
    ));

    // 4. Free plan (0 runs allowed) -> RefusedByPlan
    auth.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Free),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    assert!(matches!(
        rq.add_workflow_to_queue(RunRequest {
            workflow_id: wf_enabled.to_string(),
            return_values: Map::new(),
            record_trigger_chain: Vec::new(),
        })
        .await?,
        QueuedRun::RefusedByPlan { .. }
    ));

    // 5. Growth plan -> Scheduled + seeds & increments quota cache!
    auth.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let first_sched = rq
        .add_workflow_to_queue(RunRequest {
            workflow_id: wf_enabled.to_string(),
            return_values: map_of(json!({ "source": "test" })),
            record_trigger_chain: Vec::new(),
        })
        .await?;
    assert!(matches!(first_sched, QueuedRun::Scheduled { .. }));
    let cached_after = quota_cache.get_or_count_30d_runs(&pool, &pid_str).await?;
    assert_eq!(cached_after, 1);

    // 6. enqueue_workflow_run in-memory store refusal/schedule paths
    let mem_store = InMemoryWorkflowStore::default();
    let mem_queue = InMemoryWorkflowQueue::default();
    let mut wf_def = WorkflowDefinition {
        id: "wf-enq-1".to_string(),
        project_id: pid_str.clone(),
        name: "Enq".to_string(),
        is_enabled: false,
        is_archived: true,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph::default(),
    };
    mem_store.upsert_workflow(wf_def.clone());
    let req = ExecuteWorkflowRequest {
        workflow_id: "wf-enq-1".to_string(),
        workflow_log_id: None,
        data: json!({}).into(),
        resume_state: None,
        is_test_run: false,
        is_dry_run: false,
        pinned_step_outputs: BTreeMap::new(),
        call_chain: Vec::new(),
        caller_run_as: None,
        run_only_component_id: None,
        timeout_ms: None,
        started_by_user_id: None,
        fail_on_unresolved_references: false,
        record_trigger_chain: Vec::new(),
    };
    assert!(
        enqueue_workflow_run(&mem_store, &mem_queue, req.clone(), None)
            .await
            .is_err()
    );
    wf_def.is_archived = false;
    mem_store.upsert_workflow(wf_def.clone());
    assert!(
        enqueue_workflow_run(&mem_store, &mem_queue, req.clone(), None)
            .await
            .is_err()
    );
    wf_def.is_enabled = true;
    mem_store.upsert_workflow(wf_def);
    mem_store.set_project_blocked(&pid_str, true);
    assert!(
        enqueue_workflow_run(&mem_store, &mem_queue, req.clone(), None)
            .await
            .is_err()
    );
    mem_store.set_project_blocked(&pid_str, false);
    assert!(matches!(
        enqueue_workflow_run(&mem_store, &mem_queue, req, Some("dedup-1".to_string())).await?,
        EnqueuedWorkflowRun::Scheduled { .. }
    ));

    // 7. Label-scoped + Owned-scoped CustomRolePermission in run_as.rs
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
           VALUES ($1, $2, 'Prod', $3, '#ff0000', 1)"#,
    )
    .bind(label_id)
    .bind(project_id)
    .bind(format!("prod-{label_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRole" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'ScopedRole', $3, 1)"#,
    )
    .bind(role_id)
    .bind(project_id)
    .bind(format!("scoped-{role_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRolePermission" ("_id", "projectId", "customRoleId", "permission", "scope", "version")
           VALUES ($1, $2, $3, 'ReadIncident', 'Labels', 1)"#,
    )
    .bind(perm_id)
    .bind(project_id)
    .bind(role_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRolePermissionLabel" ("customRolePermissionId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(perm_id)
    .bind(label_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CustomRolePermission" ("_id", "projectId", "customRoleId", "permission", "scope", "version")
           VALUES ($1, $2, $3, 'EditIncident', 'Owned', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(role_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isBlocked", "version")
           VALUES ($1, 'scoped@wf.test', 'Scoped User', $2, false, 1)"#,
    )
    .bind(user_id)
    .bind(format!("u-{user_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'ScopedTeam', $3, 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{team_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
           VALUES ($1, $2, $3, $4, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    // User does NOT have ReadIncident -> resolve_for_run refuses with missing permission!
    assert!(resolve_for_run(
        &pool,
        &svc,
        &pid_str,
        Some(&json!("CustomRole")),
        Some(&role_id.to_string()),
        Some(&user_id.to_string()),
        None,
    )
    .await
    .is_err());

    Ok(())
}
