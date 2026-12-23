//! Integration tests for `ou-workflow` Wave 2C features:
//! - `WorkflowState::with_auth_resolver` authenticating real signed-in users via `AuthResolver`
//! - `LiveIntegrationBackend` delivering Email, SMS, Call, Slack, Teams, Discord, Mattermost,
//!   Telegram, and signed Outgoing Webhook steps with SSRF protection
//! - `WorkflowJobExecutor` executing queued `Workflow:Run` jobs end-to-end via
//!   `ou_workers::WorkerRuntime` + PostgreSQL `PgWorkflowStore` + `PgRunQueue`

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{header, Request, StatusCode};
use axum::routing::post;
use axum::Router;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac as _};
use http_body_util::BodyExt as _;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, PgAuthResolver, PgAuthSettings, ProjectAuthState,
    UserSessionClaims,
};
use ou_config::EnvSource;
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::messaging_push::TelegramClient;
use ou_notifications::project_messaging::{MessagingCostConfig, ProjectSendChecks};
use ou_notifications::voice_sms::TwilioClient;
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{PgQueueBackend, WorkerConfig, WorkerQueueBackend, WorkerRuntime};
use ou_workflow::{
    build_router, BaseModelStore, InMemoryBaseModelStore, InMemoryWorkflowQueue,
    InMemoryWorkflowStore, IntegrationBackend, LiveIntegrationBackend, PgBaseModelStore,
    PgRunQueue, PgWorkflowStore, QueuedRun, RunRequest, WorkflowDefinition, WorkflowEdge,
    WorkflowEngine, WorkflowGraph, WorkflowJobExecutor, WorkflowNode, WorkflowQueue, WorkflowRunAs,
    WorkflowState, WorkflowStatus, WorkflowStore, WORKFLOW_QUEUE_NAME,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct RecordingMail {
    sent: Mutex<Vec<EmailMessage>>,
}

#[async_trait]
impl MailTransport for RecordingMail {
    fn provider_name(&self) -> &'static str {
        "recording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push(message.clone());
        Ok(Some("msg-123".to_owned()))
    }
}

#[derive(Debug)]
struct FixedLoopbackDns;

#[async_trait]
impl DnsLookup for FixedLoopbackDns {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

type CaptureLog = Arc<Mutex<Vec<(String, String)>>>;

async fn start_capture_server(
    response_body: &'static str,
) -> Result<(String, CaptureLog), std::io::Error> {
    let captured: CaptureLog = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .fallback(post(
            move |AxumState(log): AxumState<CaptureLog>,
                  uri: axum::http::Uri,
                  body: String| async move {
                log.lock().push((uri.path().to_owned(), body));
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    response_body,
                )
            },
        ))
        .with_state(Arc::clone(&captured));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), captured))
}

fn json_map(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn simple_manual_workflow(wf_id: &str, project_id: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        id: wf_id.to_owned(),
        project_id: project_id.to_owned(),
        name: "Manual Echo".to_owned(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_owned()),
        trigger_arguments: Map::new(),
        graph: WorkflowGraph {
            nodes: vec![
                WorkflowNode {
                    id: "trigger-1".to_owned(),
                    component_id: "manual".to_owned(),
                    is_trigger: true,
                    title: Some("Manual".to_owned()),
                    arguments: Map::new(),
                },
                WorkflowNode {
                    id: "log-1".to_owned(),
                    component_id: "log".to_owned(),
                    is_trigger: false,
                    title: Some("Log".to_owned()),
                    arguments: json_map(json!({ "value": "hello from workflow" })),
                },
            ],
            edges: vec![WorkflowEdge {
                source_node_id: "trigger-1".to_owned(),
                source_port_id: "out".to_owned(),
                target_node_id: "log-1".to_owned(),
            }],
        },
        run_as: WorkflowRunAs::Default,
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
    }
}

#[tokio::test]
async fn workflow_state_authenticates_real_sessions_and_permissions_via_auth_resolver() -> TestResult
{
    let project_id = Uuid::new_v4().to_string();
    let wf_id = Uuid::new_v4().to_string();
    let editor_id = Uuid::new_v4().to_string();
    let viewer_id = Uuid::new_v4().to_string();
    let blocked_id = Uuid::new_v4().to_string();

    let resolver = Arc::new(InMemoryAuthResolver::new("workflow-jwt-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        &editor_id,
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["User".to_owned()],
        },
    );
    resolver.set_user_tenant_permissions(
        &editor_id,
        &project_id,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("EditWorkflow")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_global_permissions(
        &viewer_id,
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["User".to_owned()],
        },
    );
    resolver.set_user_tenant_permissions(
        &viewer_id,
        &project_id,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadWorkflow")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.block_user(&blocked_id);

    let exp = Some((Utc::now() + ChronoDuration::hours(1)).timestamp());
    let editor_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: editor_id.clone(),
        session_id: Some("sess-editor".to_owned()),
        is_master_admin: false,
        exp,
    })?;
    let viewer_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.clone(),
        session_id: Some("sess-viewer".to_owned()),
        is_master_admin: false,
        exp,
    })?;
    let blocked_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: blocked_id.clone(),
        session_id: Some("sess-blocked".to_owned()),
        is_master_admin: false,
        exp,
    })?;

    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(simple_manual_workflow(&wf_id, &project_id));
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let models = Arc::new(InMemoryBaseModelStore::default());
    let state = Arc::new(
        WorkflowState::in_memory("cluster-secret", store, Arc::clone(&queue), models)
            .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>),
    );
    let app = build_router(state);

    // 1. Editor authenticated via `user-token` cookie can run workflow manually -> 200
    let req = Request::builder()
        .method("POST")
        .uri(format!("/workflow/manual/run/{wf_id}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, format!("user-token={editor_jwt}"))
        .header("tenantid", project_id.as_str())
        .body(Body::from(json!({ "data": { "foo": "bar" } }).to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(queue.queued_jobs().len(), 1);

    // 2. Viewer lacking EditWorkflow/WorkflowMember is refused with 422
    let req_viewer = Request::builder()
        .method("POST")
        .uri(format!("/workflow/manual/run/{wf_id}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {viewer_jwt}"))
        .header("tenantid", project_id.as_str())
        .body(Body::from(json!({ "data": {} }).to_string()))?;
    let resp_viewer = app.clone().oneshot(req_viewer).await?;
    assert_eq!(resp_viewer.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Blocked user is refused with 401
    let req_blocked = Request::builder()
        .method("POST")
        .uri(format!("/workflow/manual/run/{wf_id}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {blocked_jwt}"))
        .header("tenantid", project_id.as_str())
        .body(Body::from(json!({ "data": {} }).to_string()))?;
    let resp_blocked = app.clone().oneshot(req_blocked).await?;
    assert_eq!(resp_blocked.status(), StatusCode::UNAUTHORIZED);

    // 4. Invalid JWT is refused with 401
    let req_bad = Request::builder()
        .method("POST")
        .uri(format!("/workflow/manual/run/{wf_id}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer invalid.token.here")
        .header("tenantid", project_id.as_str())
        .body(Body::from(json!({ "data": {} }).to_string()))?;
    let resp_bad = app.oneshot(req_bad).await?;
    assert_eq!(resp_bad.status(), StatusCode::UNAUTHORIZED);
    let _ = resp_bad.into_body().collect().await?;

    Ok(())
}

#[tokio::test]
async fn live_integration_backend_delivers_all_channels_and_blocks_ssrf() -> TestResult {
    // 1. Default strict SSRF policy blocks loopback/private webhook targets!
    let strict_backend = LiveIntegrationBackend::new()
        .with_enforce_provider_hosts(false)
        .with_dns_lookup(Arc::new(FixedLoopbackDns));
    let ssrf_err = strict_backend
        .execute_integration(
            "slack-send-message-to-channel",
            "proj-1",
            &json_map(json!({
                "webhook-url": "http://127.0.0.1:9999/hook",
                "text": "should be blocked"
            })),
        )
        .await;
    assert!(ssrf_err.is_err());

    // 2. Provider host enforcement rejects non-Slack URLs when enabled
    let host_strict = LiveIntegrationBackend::new();
    let bad_slack = host_strict
        .execute_integration(
            "slack-send-message-to-channel",
            "proj-1",
            &json_map(json!({
                "webhook-url": "https://evil.example.com/hook",
                "text": "nope"
            })),
        )
        .await;
    assert!(bad_slack.is_err());

    // 3. Real deliveries to local mock servers when explicitly allowlisted in SSRF policy
    let (hook_base, hook_log) = start_capture_server(r#"{"ok":true}"#).await?;
    let (twilio_base, twilio_log) = start_capture_server(r#"{"sid":"SM12345"}"#).await?;
    let (tg_base, tg_log) =
        start_capture_server(r#"{"ok":true,"result":{"message_id":42}}"#).await?;
    let mail = Arc::new(RecordingMail::default());

    let allow_loopback = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let backend = LiveIntegrationBackend::new()
        .with_mail_transport(Arc::clone(&mail) as Arc<dyn MailTransport>)
        .with_twilio_client(Arc::new(TwilioClient::new(
            "AC123",
            "tok",
            "+15550001111",
            Some(twilio_base),
        )))
        .with_telegram_client(Arc::new(TelegramClient::new(&tg_base)))
        .with_ssrf_policy(allow_loopback)
        .with_dns_lookup(Arc::new(FixedLoopbackDns))
        .with_enforce_provider_hosts(false)
        .with_webhook_retry_delays([Duration::from_millis(1), Duration::from_millis(1)]);

    // Email
    let email_res = backend
        .execute_integration(
            "send-email",
            "proj-1",
            &json_map(json!({
                "to": "oncall@acme.test",
                "from": "alerts@acme.test",
                "subject": "API Alert",
                "body": "<p>Down</p>"
            })),
        )
        .await?;
    assert_eq!(email_res["delivered"], true);
    assert_eq!(mail.sent.lock().len(), 1);

    // SMS
    let sms_res = backend
        .execute_integration(
            "send-sms",
            "proj-1",
            &json_map(json!({ "to": "+15559990000", "message": "DB CPU high" })),
        )
        .await?;
    assert_eq!(sms_res["sid"], "SM12345");

    // Voice Call
    let call_res = backend
        .execute_integration(
            "make-call",
            "proj-1",
            &json_map(json!({ "to": "+15559990000", "message": "Checkout incident" })),
        )
        .await?;
    assert_eq!(call_res["sid"], "SM12345");
    assert_eq!(twilio_log.lock().len(), 2);

    // Slack webhook
    let slack_res = backend
        .execute_integration(
            "slack-send-message-to-channel",
            "proj-1",
            &json_map(json!({ "webhook-url": format!("{hook_base}/slack"), "text": "Hi Slack" })),
        )
        .await?;
    assert_eq!(slack_res["delivered"], true);

    // Microsoft Teams webhook
    let teams_res = backend
        .execute_integration(
            "microsoft-teams-send-message-to-channel",
            "proj-1",
            &json_map(json!({
                "webhook-url": format!("{hook_base}/teams"),
                "title": "Incident",
                "text": "Hi Teams"
            })),
        )
        .await?;
    assert_eq!(teams_res["delivered"], true);

    // Discord webhook
    let discord_res = backend
        .execute_integration(
            "discord-send-message-to-channel",
            "proj-1",
            &json_map(
                json!({ "webhook-url": format!("{hook_base}/discord"), "text": "Hi Discord" }),
            ),
        )
        .await?;
    assert_eq!(discord_res["delivered"], true);

    // Mattermost webhook
    let mm_res = backend
        .execute_integration(
            "mattermost-send-message-to-channel",
            "proj-1",
            &json_map(json!({ "webhook-url": format!("{hook_base}/hooks/abcdefghijklmnopqrstuvwxyz"), "text": "Hi Mattermost" })),
        )
        .await?;
    assert_eq!(mm_res["delivered"], true);

    // Signed outgoing webhook
    let wh_res = backend
        .execute_integration(
            "send-webhook",
            "proj-1",
            &json_map(json!({
                "url": format!("{hook_base}/webhook"),
                "secret": "whsec_test",
                "event-type": "workflow.alert",
                "payload": { "severity": "critical" }
            })),
        )
        .await?;
    assert_eq!(wh_res["delivered"], true);
    assert_eq!(hook_log.lock().len(), 5);

    // Telegram
    let tg_res = backend
        .execute_integration(
            "telegram-send-message-to-chat",
            "proj-1",
            &json_map(json!({
                "bot-token": "123456:ABC-test",
                "chat-id": "-1001",
                "text": "Hi Telegram"
            })),
        )
        .await?;
    assert_eq!(tg_res["messageId"], 42);
    assert_eq!(tg_log.lock().len(), 1);

    Ok(())
}

#[tokio::test]
async fn workflow_job_executor_runs_pg_queued_workflow_end_to_end_on_worker_runtime() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let wf_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'WF Exec', 'wf-exec')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let graph = json!({
        "nodes": [
            {
                "id": "n-trigger",
                "data": {
                    "id": "n-trigger",
                    "metadataId": "manual",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {}
                }
            },
            {
                "id": "n-email",
                "data": {
                    "id": "n-email",
                    "metadataId": "send-email",
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": {
                        "to": "ops@wf.test",
                        "from": "noreply@wf.test",
                        "subject": "Queued run {{local.components.n-trigger.returnValues.note}}",
                        "body": "Executed via WorkerRuntime"
                    }
                }
            }
        ],
        "edges": [
            {
                "source": "n-trigger",
                "sourceHandle": "out",
                "target": "n-email",
                "targetHandle": "in"
            }
        ]
    });

    sqlx::query(
        r#"
        INSERT INTO "Workflow" (_id, version, "projectId", name, slug, "isEnabled", "isArchived", graph)
        VALUES ($1, 1, $2, 'Queued Email WF', 'queued-email-wf', true, false, $3)
        "#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(graph)
    .execute(&pool)
    .await?;

    // Set up PostgreSQL job queue, WorkerRuntime, PgWorkflowStore, LiveIntegrationBackend, and WorkflowJobExecutor.
    let pg_jobs = PgJobQueue::new(pool.clone());
    pg_jobs.ensure_schema().await?;
    let queue_backend: Arc<dyn WorkerQueueBackend> = Arc::new(PgQueueBackend::new(pool.clone()));

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "wf-exec-enc-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings::default(),
        "wf-exec-sign-key".to_owned(),
    ));
    let run_queue = PgRunQueue::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::clone(&resolver),
        Arc::clone(&queue_backend),
    );

    let queued = run_queue
        .add_workflow_to_queue(RunRequest {
            workflow_id: wf_id.to_string(),
            return_values: json_map(json!({ "note": "live-pg" })),
        })
        .await?;
    let workflow_log_id = match queued {
        QueuedRun::Scheduled { workflow_log_id } => workflow_log_id,
        other => return Err(format!("expected Scheduled run, got {other:?}").into()),
    };

    let mail = Arc::new(RecordingMail::default());
    let live_backend = Arc::new(
        LiveIntegrationBackend::new()
            .with_mail_transport(Arc::clone(&mail) as Arc<dyn MailTransport>),
    );
    let wf_store = Arc::new(PgWorkflowStore::new(
        pool.clone(),
        Arc::clone(&service),
        "wf-exec-enc-secret".to_owned(),
        None,
    ));
    let wf_queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine =
        WorkflowEngine::in_memory(Arc::clone(&wf_store) as Arc<dyn WorkflowStore>, wf_queue);
    engine.integration_backend = live_backend;

    let executor = Arc::new(WorkflowJobExecutor::new(Arc::new(engine)));
    let probe_runner = Arc::new(InMemoryOwnerProbeRunner::new());
    let owner_dispatcher = Arc::new(OwnerNotificationDispatcher::with_default_jobs(probe_runner));
    let runtime = WorkerRuntime::new(
        WorkerConfig::from_env(&EnvSource::new()),
        Arc::clone(&queue_backend),
        Arc::new(ou_workers::execution::InMemoryCronLeaseStore::default()),
        Arc::new(ou_cache::LocalCacheBackend::new(100)),
        Arc::new(ou_workers::execution::InMemoryProcessRegistry::default()),
        Arc::new(ou_workers::execution::InMemoryRunRecorder::default()),
        owner_dispatcher,
    );
    executor.register_on(&runtime);
    assert!(runtime.driven_queues().contains(&QueueName::Workflow));

    // Claim the queued Workflow:Run job from PostgreSQL and process it through WorkerRuntime!
    let claimed = pg_jobs
        .claim_next(WORKFLOW_QUEUE_NAME, "test-worker", Duration::from_secs(30))
        .await?
        .ok_or("expected queued Workflow:Run job in ou_jobs")?;
    let outcome = runtime
        .process_claimed_job(QueueName::Workflow, claimed)
        .await?;
    assert!(matches!(
        outcome,
        ou_workers::JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    // Verify the email was delivered AND the WorkflowLog row in PostgreSQL is now Success!
    let sent_emails = mail.sent.lock().clone();
    assert_eq!(sent_emails.len(), 1);
    assert_eq!(sent_emails[0].to, "ops@wf.test");
    assert_eq!(sent_emails[0].subject, "Queued run live-pg");

    let final_log = wf_store
        .get_log(&workflow_log_id)
        .await?
        .ok_or("expected WorkflowLog row")?;
    assert_eq!(final_log.workflow_status, WorkflowStatus::Success);

    Ok(())
}

#[tokio::test]
async fn live_integration_backend_enforces_13926_credential_loading_and_ssrf_pinning() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Handoff 13926', 'handoff-13926')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let (slack_base, slack_log) =
        start_capture_server(r#"{"ok":true,"ts":"123.456","channel":"C12345678"}"#).await?;

    // 1. Caller-supplied bot-token is NEVER used for Slack connected channels (#13926).
    let backend = LiveIntegrationBackend::new()
        .with_slack_client(Arc::new(ou_notifications::slack::SlackClient::new(
            &slack_base,
            false,
        )))
        .with_pg_workspace_auth(pool.clone())
        .with_dns_lookup(Arc::new(FixedLoopbackDns));
    let no_connection = backend
        .execute_integration(
            "slack-send-message-to-channel",
            &project_id.to_string(),
            &json_map(json!({
                "channel-id": "C12345678",
                "bot-token": "xoxb-attacker-supplied",
                "text": "must not use caller token"
            })),
        )
        .await;
    assert!(
        no_connection.is_err(),
        "caller-supplied bot-token must never be trusted when project has no saved Slack auth"
    );
    assert!(slack_log.lock().is_empty());

    // 2. Saving WorkspaceProjectAuthToken in PostgreSQL lets the server load the real bot token.
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           (_id, version, "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
           VALUES ($1, 1, $2, 'Slack', 'T12345', 'xoxb-db-saved-token', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    let delivered = backend
        .execute_integration(
            "slack-send-message-to-channel",
            &project_id.to_string(),
            &json_map(json!({
                "channel-id": "#C12345678",
                "bot-token": "xoxb-attacker-supplied",
                "text": "uses db token only"
            })),
        )
        .await?;
    assert_eq!(delivered["delivered"], true);
    assert_eq!(slack_log.lock().len(), 1);

    // 3. Caller-supplied resolved_ips cannot bypass SSRF validation on send-webhook or chat webhooks.
    let ssrf_attempt = backend
        .execute_integration(
            "send-webhook",
            &project_id.to_string(),
            &json_map(json!({
                "url": "http://169.254.169.254/latest/meta-data/",
                "resolved_ips": ["93.184.216.34"],
                "resolvedIps": ["93.184.216.34"],
                "payload": { "test": true }
            })),
        )
        .await;
    assert!(
        ssrf_attempt.is_err(),
        "caller-supplied resolved_ips must be ignored and SSRF-blocked"
    );

    // 4. Malformed Telegram bot token is refused without quoting the credential in the error.
    let bad_tg_token = "123456:secret/../../admin?evil=1";
    let bad_tg = backend
        .execute_integration(
            "telegram-send-message-to-chat",
            &project_id.to_string(),
            &json_map(json!({
                "bot-token": bad_tg_token,
                "chat-id": "-1001",
                "text": "hello"
            })),
        )
        .await;
    let err_msg = bad_tg.err().map(|e| e.to_string()).unwrap_or_default();
    assert!(
        err_msg.contains("Telegram Bot Token is not in a valid format"),
        "unexpected error: {err_msg}"
    );
    assert!(
        !err_msg.contains(bad_tg_token),
        "error message must never quote the raw bot token: {err_msg}"
    );

    Ok(())
}

#[tokio::test]
async fn huntress_webhook_records_state_in_pg_handles_blocked_project_403_and_resolves_db_fields(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let wf_id = Uuid::new_v4();
    let secret_key = format!("hk-{}", Uuid::new_v4());
    let signing_secret = "whsec_dGVzdC1odW50cmVzcy1zZWNyZXQta2V5LTMxIQ==";

    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "isBlocked")
           VALUES ($1, 1, 'Huntress Live', 'huntress-live', false)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let sev_crit = Uuid::new_v4();
    let sev_high = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $3, 'Critical', 'critical', '#ef4444', 1, false),
                  ($2, 1, $3, 'High', 'high', '#f59e0b', 2, false)"#,
    )
    .bind(sev_crit)
    .bind(sev_high)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let graph = json!({
        "nodes": [
            {
                "id": "n-huntress",
                "data": {
                    "id": "n-huntress",
                    "metadataId": "huntress-incident-report",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {}
                }
            }
        ],
        "edges": []
    });
    sqlx::query(
        r#"INSERT INTO "Workflow"
           (_id, version, "projectId", name, slug, "isEnabled", "isArchived",
            "triggerId", "triggerArguments", "webhookSecretKey", "webhookSigningSecret", graph)
           VALUES ($1, 1, $2, 'Huntress WF', 'huntress-wf', true, false,
                   'huntress-incident-report', '{}'::jsonb, $3, $4, $5)"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(&secret_key)
    .bind(signing_secret)
    .bind(sqlx::types::Json(graph))
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let wf_store = Arc::new(PgWorkflowStore::new(
        pool.clone(),
        Arc::clone(&pg_service),
        "enc-secret",
        None,
    ));
    let model_store = Arc::new(PgBaseModelStore::new(pool.clone(), Arc::clone(&pg_service)));
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&wf_store) as Arc<dyn WorkflowStore>,
        Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
    );
    engine.model_store = Arc::clone(&model_store) as Arc<dyn BaseModelStore>;
    let engine = Arc::new(engine);

    let state = Arc::new(WorkflowState {
        cluster_key: "cluster-key".to_string(),
        server_products: None,
        store: Arc::clone(&wf_store) as Arc<dyn WorkflowStore>,
        queue: Arc::clone(&queue) as Arc<dyn WorkflowQueue>,
        model_store: Arc::clone(&model_store) as Arc<dyn BaseModelStore>,
        engine: Arc::clone(&engine),
        schedule_reconciler: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
        huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(64)),
        member_tokens: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
        auth_resolver: None,
        cluster_key_authorization: None,
    });
    let app = build_router(state);

    let payload = json!({
        "event_type": "incident_report.created",
        "id": 777,
        "organization": { "id": 19, "name": "Contoso MSP" },
        "severity": "critical",
        "status": "sent",
        "subject": "CRITICAL - Incident on SRV-09 (Contoso MSP)",
        "summary": "Suspicious persistence detected.",
        "platform": "windows",
        "indicator_counts": { "footholds": 2 }
    })
    .to_string();

    // 1. Unsigned request -> 401 and records lastWebhookError / lastWebhookErrorAt without touching updatedAt.
    let updated_before: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar(r#"SELECT "updatedAt" FROM "Workflow" WHERE _id = $1"#)
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    let unsigned_req = Request::builder()
        .method("POST")
        .uri(format!("/workflow/huntress/{secret_key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.clone()))?;
    let unsigned_resp = app.clone().oneshot(unsigned_req).await?;
    assert_eq!(unsigned_resp.status(), StatusCode::UNAUTHORIZED);
    let err_state = wf_store.get_webhook_state(&wf_id.to_string()).await?;
    assert!(err_state.last_webhook_error.is_some());
    assert!(err_state.last_webhook_error_at.is_some());
    assert!(err_state.last_webhook_request_at.is_none());
    let updated_after_err: chrono::DateTime<chrono::Utc> =
        sqlx::query_scalar(r#"SELECT "updatedAt" FROM "Workflow" WHERE _id = $1"#)
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(updated_before, updated_after_err);

    // Helper to sign Svix / Standard Webhooks request
    let sign_req =
        |msg_id: &str, body: &str| -> Result<Request<Body>, Box<dyn std::error::Error>> {
            let ts = Utc::now().timestamp().to_string();
            let raw_secret = base64::engine::general_purpose::STANDARD
                .decode(signing_secret.strip_prefix("whsec_").unwrap_or(""))?;
            let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&raw_secret)?;
            mac.update(format!("{msg_id}.{ts}.{body}").as_bytes());
            let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
            Ok(Request::builder()
                .method("POST")
                .uri(format!("/workflow/huntress/{secret_key}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header("svix-id", msg_id)
                .header("svix-timestamp", ts)
                .header("svix-signature", format!("v1,{sig}"))
                .body(Body::from(body.to_string()))?)
        };

    // 2. Blocked project -> 403 Forbidden and forgets delivery (so retry succeeds after unblock).
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let blocked_resp = app.clone().oneshot(sign_req("msg-777", &payload)?).await?;
    assert_eq!(blocked_resp.status(), StatusCode::FORBIDDEN);
    assert!(queue.queued_jobs().is_empty());

    // 3. Unblock project and replay the exact same svix-id -> 200 Scheduled, clears lastWebhookError, sets lastWebhookRequestAt!
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = false WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let ok_resp = app.clone().oneshot(sign_req("msg-777", &payload)?).await?;
    assert_eq!(ok_resp.status(), StatusCode::OK);
    let ok_state = wf_store.get_webhook_state(&wf_id.to_string()).await?;
    assert!(ok_state.last_webhook_request_at.is_some());
    assert!(ok_state.last_webhook_error.is_none());
    assert!(ok_state.last_webhook_error_at.is_none());

    // 4. Execute the queued workflow against PostgreSQL and verify DB-resolved incident fields + auto-created Label!
    let queued = queue.queued_jobs();
    assert_eq!(queued.len(), 1);
    let executed = engine.execute(queued[0].request.clone()).await?;
    assert_eq!(executed.workflow_status, WorkflowStatus::Success);
    assert_eq!(executed.step_trace.len(), 1);
    let rv = &executed.step_trace[0].return_values;
    assert_eq!(
        rv["incident-title"],
        "Huntress: Incident on SRV-09 (Contoso MSP)"
    );
    assert_eq!(rv["incident-severity-id"], sev_crit.to_string());
    let created_label_id = rv["organization-label-id"]
        .as_str()
        .ok_or("expected organization-label-id")?;
    assert!(!created_label_id.is_empty());
    let db_label_name: String =
        sqlx::query_scalar(r#"SELECT name FROM "Label" WHERE _id = $1::uuid AND "projectId" = $2"#)
            .bind(created_label_id)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(db_label_name, "Contoso MSP");

    Ok(())
}

/// A workflow's texts and calls are counted for OneUptime Health > Delivery as every SMS and
/// call the server sends (#15398): on the server's account, for the workflow's project - sent,
/// failed with Twilio's code, or failed with nothing to send through. Keys of this test's own
/// in the Valkey every test shares, taken out after; nextest runs it in a process of its own.
#[tokio::test]
async fn a_workflow_s_texts_and_calls_are_counted_for_delivery() -> TestResult {
    use ou_cache::{CacheBackend as _, ValkeyCacheBackend};
    use ou_delivery_ledger::{
        DeliveryChannel, DeliveryConfig, DeliveryLedger, LedgerRead, HOUR_MS,
    };

    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-workflow-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    ou_delivery_ledger::install(ledger.clone());

    let (twilio_base, _) = start_capture_server(r#"{"sid":"SM12345"}"#).await?;
    // A Twilio that refuses every message to the number.
    let refusing = Router::new().fallback(|| async {
        (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "application/json")],
            r#"{"code":21610,"message":"Attempt to send to unsubscribed recipient"}"#,
        )
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let refusing_base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, refusing).await;
    });
    let twilio_of = |base: String| {
        LiveIntegrationBackend::new().with_twilio_client(Arc::new(TwilioClient::new(
            "AC123",
            "tok",
            "+15550001111",
            Some(base),
        )))
    };
    let project_id = Uuid::new_v4().to_string();
    let sms = json_map(json!({ "to": "+15559990000", "message": "DB CPU high" }));
    let call = json_map(json!({ "to": "+15559990000", "message": "Checkout incident" }));

    let sent = twilio_of(twilio_base.clone())
        .execute_integration("send-sms", &project_id, &sms)
        .await?;
    assert_eq!(sent["sid"], "SM12345");
    twilio_of(twilio_base)
        .execute_integration("make-call", &project_id, &call)
        .await?;
    assert!(twilio_of(refusing_base)
        .execute_integration("send-sms", &project_id, &sms)
        .await
        .is_err());
    assert!(LiveIntegrationBackend::new()
        .execute_integration("make-call", &project_id, &call)
        .await
        .is_err());

    // Once the four are in, a moment in which another would have come: none is waited for.
    for _ in 0..50 {
        let read = ledger.read(Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let read: LedgerRead = ledger.read(Utc::now()).await?;
    let hour = Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    for hour in [hour - HOUR_MS, hour] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    for channel in [DeliveryChannel::Sms, DeliveryChannel::Call] {
        for config in DeliveryConfig::ALL {
            valkey
                .delete(&ledger.failed_projects_key(channel, config))
                .await?;
        }
    }
    let mut counted: Vec<(String, u64)> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    counted.sort();
    assert_eq!(
        counted,
        vec![
            ("call|server|0|failed|".to_string(), 1),
            ("call|server|0|sent|".to_string(), 1),
            ("sms|server|0|failed|twilio:21610".to_string(), 1),
            ("sms|server|0|sent|".to_string(), 1),
        ]
    );
    Ok(())
}

/// A workflow's texts and calls are held to its project as every message the server sends for
/// one (#15518): none for a project a master admin blocked, none while the project has SMS or
/// calls off, none its balance cannot pay for where the server bills - each counted as not sent
/// and failing the step with why - and one that went out paid from the balance: every segment of
/// a text, a minute of a call.
#[tokio::test]
async fn a_workflow_s_texts_and_calls_are_held_to_its_project_and_paid_for() -> TestResult {
    use ou_cache::{CacheBackend as _, ValkeyCacheBackend};
    use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryLedger, HOUR_MS};

    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-workflow-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    ou_delivery_ledger::install(ledger.clone());

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let checks = Arc::new(ProjectSendChecks::new(
        pool.clone(),
        Arc::new(PgEmailStore::new(service)),
        true,
        MessagingCostConfig {
            sms_default_cents: 5,
            call_default_cents_per_min: 7,
            ..MessagingCostConfig::default()
        },
    ));
    let (twilio_base, twilio_requests) = start_capture_server(r#"{"sid":"SM12345"}"#).await?;
    let backend = LiveIntegrationBackend::new()
        .with_twilio_client(Arc::new(TwilioClient::new(
            "AC123",
            "tok",
            "+15550001111",
            Some(twilio_base),
        )))
        .with_project_send_checks(checks);
    let project = |blocked: bool, channels_on: bool, balance: i32| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4().to_string();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "isBlocked",
                       "enableSmsNotifications", "enableCallNotifications",
                       "smsOrCallCurrentBalanceInUSDCents", "version")
                   VALUES ($1::uuid, 'Acme', $1, $2, $3, $3, $4, 1)"#,
            )
            .bind(&id)
            .bind(blocked)
            .bind(channels_on)
            .bind(balance)
            .execute(&pool)
            .await
            .map(|_| id)
        }
    };
    let balance_of = |id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i32>(
                r#"SELECT "smsOrCallCurrentBalanceInUSDCents" FROM "Project" WHERE "_id" = $1::uuid"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let sms = json_map(json!({ "to": "+15559990000", "message": "a".repeat(161) }));
    let call = json_map(json!({ "to": "+15559990000", "message": "Checkout incident" }));
    let refusal = |result: Result<Value, ou_workflow::WorkflowError>| match result {
        Ok(answer) => format!("sent: {answer}"),
        Err(error) => error.to_string(),
    };

    let blocked = project(true, true, 100).await?;
    let blocked_words = "This project has been blocked. Please contact your administrator.";
    assert!(refusal(
        backend
            .execute_integration("send-sms", &blocked, &sms)
            .await
    )
    .contains(&format!("SMS not sent: {blocked_words}")));
    assert!(refusal(
        backend
            .execute_integration("make-call", &blocked, &call)
            .await
    )
    .contains(&format!("Call not sent: {blocked_words}")));
    let off = project(false, false, 100).await?;
    assert!(
        refusal(backend.execute_integration("send-sms", &off, &sms).await)
            .contains("SMS not sent: SMS notifications are not enabled for this project.")
    );
    assert!(
        refusal(backend.execute_integration("make-call", &off, &call).await)
            .contains("Call not placed: Call notifications are not enabled for this project.")
    );
    let empty = project(false, true, 0).await?;
    assert!(
        refusal(backend.execute_integration("send-sms", &empty, &sms).await)
            .contains("SMS not sent: Cannot send SMS because of low balance.")
    );
    assert!(refusal(
        backend
            .execute_integration("make-call", &empty, &call)
            .await
    )
    .contains("Call not placed: Cannot make a call because of low balance."));
    assert!(twilio_requests.lock().is_empty(), "nothing went out");
    assert_eq!(balance_of(blocked).await?, 100);
    assert_eq!(balance_of(off).await?, 100);

    let paying = project(false, true, 100).await?;
    let sent = backend
        .execute_integration("send-sms", &paying, &sms)
        .await?;
    assert_eq!(sent["sid"], "SM12345");
    // 161 characters: two segments, at 5 cents each.
    assert_eq!(balance_of(paying.clone()).await?, 90);
    backend
        .execute_integration("make-call", &paying, &call)
        .await?;
    assert_eq!(balance_of(paying).await?, 83);
    assert_eq!(twilio_requests.lock().len(), 2);

    for _ in 0..50 {
        let read = ledger.read(Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= 8 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let read = ledger.read(Utc::now()).await?;
    let hour = Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    for hour in [hour - HOUR_MS, hour] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    for channel in [DeliveryChannel::Sms, DeliveryChannel::Call] {
        for config in DeliveryConfig::ALL {
            valkey
                .delete(&ledger.failed_projects_key(channel, config))
                .await?;
        }
    }
    let mut counted: Vec<(String, u64)> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    counted.sort();
    assert_eq!(
        counted,
        vec![
            ("call|server|0|not_sent|".to_string(), 3),
            ("call|server|0|sent|".to_string(), 1),
            ("sms|server|0|not_sent|".to_string(), 3),
            ("sms|server|0|sent|".to_string(), 1),
        ]
    );
    Ok(())
}

/// Regression (#15935): a billed workflow SMS or call whose configured cost is `0` cents is held
/// back as Low Balance when the project's balance is `0`, and goes out when balance is positive.
#[tokio::test]
async fn a_billed_workflow_sms_or_call_with_zero_cost_is_held_back_on_zero_balance() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let checks = Arc::new(ProjectSendChecks::new(
        pool.clone(),
        Arc::new(PgEmailStore::new(service)),
        true,
        MessagingCostConfig::default(),
    ));
    let (twilio_base, twilio_requests) = start_capture_server(r#"{"sid":"SM99999"}"#).await?;
    let backend = LiveIntegrationBackend::new()
        .with_twilio_client(Arc::new(TwilioClient::new(
            "AC123",
            "tok",
            "+15550001111",
            Some(twilio_base),
        )))
        .with_project_send_checks(checks);

    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "isBlocked",
               "enableSmsNotifications", "enableCallNotifications",
               "smsOrCallCurrentBalanceInUSDCents", "version")
           VALUES ($1::uuid, 'Acme', $1, FALSE, TRUE, TRUE, 0, 1)"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;

    let sms = json_map(json!({ "to": "+15559990000", "message": "Checkout incident" }));
    let call = json_map(json!({ "to": "+15559990000", "message": "Checkout incident" }));

    let sms_err = backend
        .execute_integration("send-sms", &project_id, &sms)
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(
        sms_err.contains("SMS not sent: Cannot send SMS because of low balance."),
        "{sms_err}"
    );
    let call_err = backend
        .execute_integration("make-call", &project_id, &call)
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(
        call_err.contains("Call not placed: Cannot make a call because of low balance."),
        "{call_err}"
    );
    assert!(twilio_requests.lock().is_empty());

    // Once the balance is positive, zero-cost workflow messages go out and keep balance unchanged.
    sqlx::query(
        r#"UPDATE "Project" SET "smsOrCallCurrentBalanceInUSDCents" = 1 WHERE "_id" = $1::uuid"#,
    )
    .bind(&project_id)
    .execute(&pool)
    .await?;
    let sent = backend
        .execute_integration("send-sms", &project_id, &sms)
        .await?;
    assert_eq!(sent["sid"], "SM99999");
    let called = backend
        .execute_integration("make-call", &project_id, &call)
        .await?;
    assert_eq!(called["sid"], "SM99999");
    assert_eq!(twilio_requests.lock().len(), 2);
    Ok(())
}
