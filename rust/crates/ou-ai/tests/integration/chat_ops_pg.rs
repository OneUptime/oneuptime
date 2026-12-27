//! Live PostgreSQL + HTTP end-to-end integration tests for Chat AI in Slack & Microsoft Teams (`#15091`).
//!
//! Exercises the real `ou_notifications::notification_router` wired with `ou_ai::chat_ops::LiveChatAiAnswerer`,
//! real `ProjectScopedToolExecutor` querying live PostgreSQL, real `AiService` (enforcing AI kill switch,
//! AI credits, daily limits, and `LlmLog` persistence), real `PgAiRunLimitsReader`, real Slack HMAC-SHA256
//! signature verification, real Bot Framework RS256 JWT verification, and local mock HTTP servers for Slack,
//! Bot Framework, Microsoft Graph, and operator Slack webhooks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair as _, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::extract::{Request as AxumRequest, State as AxumState};
use axum::http::{Method, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::chat_ops::LiveChatAiAnswerer;
use ou_ai::governance::AI_DISABLED_MESSAGE;
use ou_ai::run_limits::PgAiRunLimitsReader;
use ou_ai::service::{AiService, ProjectLlm, PROJECT_AI_CREDITS_USED_UP_MESSAGE};
use ou_ai::telemetry_read_scope::{TelemetryReadScopes, TelemetryScope};
use ou_ai::toolbox::TELEMETRY_NOT_HELD_MESSAGE;
use ou_ai::{
    ClickHouseQueryClient, HttpClickHouseQueryClient, LLMCompletionRequest, LLMCompletionResponse,
    LLMToolCall, LLMUsage, LlmCompletionBackend, LlmError, ObservabilityToolExecutor,
    ProjectScopedToolExecutor,
};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SLACK_SECRET: &str = "test-chat-ops-slack-secret";
const BOT_APP_ID: &str = "00000000-0000-0000-0000-00000000b07";
const ENCRYPTION_SECRET: &str = "chat-ops-pg-test-secret";
const DASHBOARD_URL: &str = "https://app.oneuptime.test/dashboard";

#[derive(Debug, Clone)]
struct RecordedHttpCall {
    method: String,
    path: String,
    query: Option<String>,
    body: String,
}

type MockResponder = Arc<dyn Fn(&RecordedHttpCall) -> (StatusCode, Value) + Send + Sync>;

struct MockHttpServer {
    base_url: String,
    calls: Arc<Mutex<Vec<RecordedHttpCall>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl MockHttpServer {
    async fn start(responder: MockResponder) -> Result<Self, Box<dyn std::error::Error>> {
        let calls = Arc::new(Mutex::new(Vec::<RecordedHttpCall>::new()));
        let state = (Arc::clone(&calls), responder);
        let app = Router::new()
            .fallback(any(
                |AxumState((calls, responder)): AxumState<(
                    Arc<Mutex<Vec<RecordedHttpCall>>>,
                    MockResponder,
                )>,
                 req: AxumRequest| async move {
                    let method = req.method().as_str().to_owned();
                    let path = req.uri().path().to_owned();
                    let query = req.uri().query().map(str::to_owned);
                    let bytes = axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024)
                        .await
                        .unwrap_or_default();
                    let body = String::from_utf8_lossy(&bytes).into_owned();
                    let call = RecordedHttpCall {
                        method,
                        path,
                        query,
                        body,
                    };
                    let (status, response) = responder(&call);
                    calls.lock().push(call);
                    (status, Json(response)).into_response()
                },
            ))
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            base_url: format!("http://{addr}"),
            calls,
            handle,
        })
    }

    fn calls(&self) -> Vec<RecordedHttpCall> {
        self.calls.lock().clone()
    }

    async fn wait_for_calls(&self, expected: usize) -> Result<(), Box<dyn std::error::Error>> {
        for _ in 0..800 {
            if self.calls.lock().len() >= expected {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Err(format!(
            "timed out waiting for {expected} HTTP calls; saw {}: {:?}",
            self.calls.lock().len(),
            self.calls()
                .iter()
                .map(|c| format!("{} {}", c.method, c.path))
                .collect::<Vec<_>>()
        )
        .into())
    }
}

struct BotKeys {
    key_pair: RsaKeyPair,
    openid: MockHttpServer,
    _jwks: MockHttpServer,
}

async fn bot_keys() -> Result<BotKeys, Box<dyn std::error::Error>> {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let jwks_body = json!({
        "keys": [{
            "kid": "chat-ops-key-1",
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"]
        }]
    });
    let jwks =
        MockHttpServer::start(Arc::new(move |_| (StatusCode::OK, jwks_body.clone()))).await?;
    let metadata = json!({ "jwks_uri": format!("{}/keys", jwks.base_url) });
    let openid =
        MockHttpServer::start(Arc::new(move |_| (StatusCode::OK, metadata.clone()))).await?;
    Ok(BotKeys {
        key_pair,
        openid,
        _jwks: jwks,
    })
}

fn bot_token(key_pair: &RsaKeyPair, audience: &str) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "chat-ops-key-1", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": audience,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": "https://smba.trafficmanager.net/teams/"
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut signature,
    )?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature)
    ))
}

fn slack_signature(secret: &str, timestamp: i64, body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let base = format!("v0:{timestamp}:{body}");
    let tag = hmac::sign(&key, base.as_bytes());
    format!("v0={}", hex::encode(tag.as_ref()))
}

/// Scripted LLM backend recording every prompt/message list sent to it.
#[derive(Debug)]
struct ScriptedLlm {
    turn: AtomicUsize,
    responses: Vec<LLMCompletionResponse>,
    captured: Arc<Mutex<Vec<LLMCompletionRequest>>>,
}

impl ScriptedLlm {
    fn new(responses: Vec<LLMCompletionResponse>) -> Self {
        Self {
            turn: AtomicUsize::new(0),
            responses,
            captured: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn captured(&self) -> Vec<LLMCompletionRequest> {
        self.captured.lock().clone()
    }
}

#[async_trait]
impl LlmCompletionBackend for ScriptedLlm {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.captured.lock().push(request.clone());
        let idx = self.turn.fetch_add(1, Ordering::SeqCst);
        let resp = self
            .responses
            .get(idx)
            .or_else(|| self.responses.last())
            .cloned()
            .ok_or_else(|| LlmError::Unanswered("no scripted response".to_owned()))?;
        Ok(resp)
    }
}

fn text_response(content: &str) -> LLMCompletionResponse {
    LLMCompletionResponse {
        content: content.to_owned(),
        tool_calls: None,
        stop_reason: Some(ou_ai::llm::StopReason::Stop),
        reasoning: None,
        usage: Some(LLMUsage {
            prompt_tokens: 120,
            completion_tokens: 45,
            total_tokens: 165,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        }),
        model_name: Some("gpt-4o-mini".to_owned()),
    }
}

fn tool_call_response(call_id: &str, tool_name: &str, args: Value) -> LLMCompletionResponse {
    let arguments = args.as_object().cloned().unwrap_or_default();
    LLMCompletionResponse {
        content: String::new(),
        tool_calls: Some(vec![LLMToolCall {
            id: call_id.to_owned(),
            name: tool_name.to_owned(),
            arguments,
            arguments_parse_error: None,
        }]),
        stop_reason: None,
        reasoning: None,
        usage: Some(LLMUsage {
            prompt_tokens: 100,
            completion_tokens: 20,
            total_tokens: 120,
            cached_input_tokens: None,
            cache_creation_tokens: None,
        }),
        model_name: Some("gpt-4o-mini".to_owned()),
    }
}

fn pg_service_on(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_owned(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    ))
}

fn ai_service_on(
    pool: &PgPool,
    service: &Arc<PgService>,
    llm: Arc<dyn LlmCompletionBackend>,
    billing_enabled: bool,
) -> Arc<dyn ProjectLlm> {
    let store = Arc::new(ou_ai::store::pg::PgAiStore::new(
        pool.clone(),
        Arc::clone(service),
    ));
    let usage = ou_ai::usage::AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        ou_ai::daily_usage::AiDailyUsageCounter::without_valkey(),
        billing_enabled,
    );
    let billing = ou_ai::billing::AiBilling::new(
        store.clone(),
        ou_ai::billing::RechargeGuard::without_valkey(),
        billing_enabled,
        None,
    );
    Arc::new(AiService::new(
        store.clone(),
        store.clone(),
        store,
        usage,
        billing,
        llm,
    ))
}

struct SeededChatProject {
    project_id: Uuid,
    incident_id: Uuid,
    slack_team_id: String,
    teams_tenant_id: String,
    owner_slack_id: String,
    member_slack_id: String,
    owner_teams_id: String,
}

async fn seed_chat_project(
    pool: &PgPool,
    service: &Arc<PgService>,
    slack_channel_id: &str,
    teams_channel_id: &str,
) -> Result<SeededChatProject, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let owner_user_id = Uuid::new_v4();
    let member_user_id = Uuid::new_v4();
    let owner_team_id = Uuid::new_v4();
    let member_team_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let provider_id = Uuid::new_v4();
    let slack_team_id = format!("T{}", Uuid::new_v4().simple());
    let teams_tenant_id = Uuid::new_v4().to_string();
    let owner_slack_id = "U_OWNER".to_owned();
    let member_slack_id = "U_MEMBER".to_owned();
    let owner_teams_id = Uuid::new_v4().to_string();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "aiContext", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'Checkout Prod', $2, true, 'Checkout owns payments and cart services.', 5000)"#,
    )
    .bind(project_id)
    .bind(format!("checkout-{}", project_id.simple()))
    .execute(pool)
    .await?;

    for (uid, email, name) in [
        (
            owner_user_id,
            format!("owner-{}@example.com", owner_user_id.simple()),
            "Alice Owner",
        ),
        (
            member_user_id,
            format!("member-{}@example.com", member_user_id.simple()),
            "Bob Member",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "slug", "email", "name", "isEmailVerified")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(uid)
        .bind(format!("user-{}", uid.simple()))
        .bind(email)
        .bind(name)
        .execute(pool)
        .await?;
    }

    for (tid, uid, role) in [
        (owner_team_id, owner_user_id, "ProjectOwner"),
        (member_team_id, member_user_id, "ProjectMember"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(role)
        .bind(format!("team-{}", tid.simple()))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(tid)
        .bind(uid)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(tid)
        .bind(role)
        .execute(pool)
        .await?;
    }

    // Seed project LLM provider so `AiService` resolves it cleanly.
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES ($1, 1, $2, 'Project OpenAI', $3, 'OpenAI', 'gpt-4o-mini', true, false, 0)"#,
    )
    .bind(provider_id)
    .bind(project_id)
    .bind(format!("openai-{}", provider_id.simple()))
    .execute(pool)
    .await?;

    // Seed incident state, severity, and an open incident linked to both Slack & Teams channels.
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1, true)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("inv-{}", state_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .bind(format!("crit-{}", severity_id.simple()))
    .execute(pool)
    .await?;

    let channels = json!([
        { "id": slack_channel_id, "name": "inc-checkout", "workspaceType": "Slack" },
        { "id": teams_channel_id, "name": "inc-checkout", "workspaceType": "MicrosoftTeams" }
    ]);
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "description", "slug",
               "currentIncidentStateId", "incidentSeverityId",
               "incidentNumber", "incidentNumberWithPrefix",
               "postUpdatesToWorkspaceChannels"
           )
           VALUES ($1, 1, $2, 'Checkout API 500s', 'Elevated 500 errors on /checkout', $3, $4, $5, 42, 'INC-42', $6)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .bind(channels)
    .execute(pool)
    .await?;

    // Seed WorkspaceProjectAuthToken & WorkspaceUserAuthToken via `PgService::create` so authToken is encrypted properly.
    let root = InteractionProps::root();
    let project_token_table = ou_db_pg::find_table("WorkspaceProjectAuthToken")
        .ok_or("WorkspaceProjectAuthToken table missing")?;
    for (workspace_type, workspace_project_id, auth_token, misc) in [
        (
            "Slack",
            slack_team_id.as_str(),
            "xoxb-chat-ops-token",
            json!({ "teamId": slack_team_id, "botUserId": "U_BOT" }),
        ),
        (
            "MicrosoftTeams",
            teams_tenant_id.as_str(),
            "teams.graph.token",
            json!({ "tenantId": teams_tenant_id }),
        ),
    ] {
        let mut data = Map::new();
        data.insert("projectId".to_owned(), json!(project_id));
        data.insert("workspaceType".to_owned(), json!(workspace_type));
        data.insert("workspaceProjectId".to_owned(), json!(workspace_project_id));
        data.insert("authToken".to_owned(), json!(auth_token));
        data.insert("miscData".to_owned(), misc);
        let _ = service
            .create(project_token_table, data, &root, Vec::new())
            .await?;
    }

    let user_token_table = ou_db_pg::find_table("WorkspaceUserAuthToken")
        .ok_or("WorkspaceUserAuthToken table missing")?;
    for (workspace_type, uid, ws_uid) in [
        ("Slack", owner_user_id, owner_slack_id.as_str()),
        ("Slack", member_user_id, member_slack_id.as_str()),
        ("MicrosoftTeams", owner_user_id, owner_teams_id.as_str()),
    ] {
        let mut data = Map::new();
        data.insert("projectId".to_owned(), json!(project_id));
        data.insert("userId".to_owned(), json!(uid));
        data.insert("workspaceType".to_owned(), json!(workspace_type));
        data.insert("workspaceUserId".to_owned(), json!(ws_uid));
        data.insert("authToken".to_owned(), json!("user-token"));
        data.insert("miscData".to_owned(), json!({}));
        let _ = service
            .create(user_token_table, data, &root, Vec::new())
            .await?;
    }

    Ok(SeededChatProject {
        project_id,
        incident_id,
        slack_team_id,
        teams_tenant_id,
        owner_slack_id,
        member_slack_id,
        owner_teams_id,
    })
}

fn build_chat_ai_router(
    pool: PgPool,
    service: Arc<PgService>,
    project_llm: Arc<dyn ProjectLlm>,
    slack_base_url: Option<String>,
    teams_graph_origin: Option<String>,
    bot_verifier: Option<Arc<BotFrameworkTokenVerifier>>,
    feedback_webhook_url: Option<String>,
) -> Router {
    let tools: Arc<dyn ObservabilityToolExecutor> =
        Arc::new(ProjectScopedToolExecutor::new(pool.clone(), None));
    let run_limits = Arc::new(
        PgAiRunLimitsReader::new(pool.clone()).with_dashboard_url(Some(DASHBOARD_URL.to_owned())),
    );
    let chat_ai = Arc::new(
        LiveChatAiAnswerer::new(
            project_llm,
            tools,
            pool.clone(),
            Arc::clone(&service),
            false,
            run_limits,
        )
        .with_dashboard_url(Some(DASHBOARD_URL.to_owned())),
    );

    let slack_client = slack_base_url.map(|base| Arc::new(SlackClient::new(base, false)));
    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.graph_origin_override = teams_graph_origin;
    let cache = Arc::new(LocalCacheBackend::new(1_000));

    let state = NotificationRouterState {
        slack_client,
        slack_signing_secret: Some(SLACK_SECRET.to_owned()),
        notification_slack_webhook_on_ai_feedback: feedback_webhook_url,
        teams_client: Some(Arc::new(teams)),
        teams_bot_token: Some("teams-bot-token".to_owned()),
        bot_verifier,
        chat_ai: Some(chat_ai),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool, service, Some(cache));

    notification_router(Arc::new(state))
}

async fn send_req(
    app: &Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let response = app.clone().oneshot(req).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, json))
}

fn signed_slack_request(
    uri: &str,
    content_type: &str,
    body: &str,
) -> Result<Request<Body>, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let sig = slack_signature(SLACK_SECRET, now, body);
    Ok(Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", content_type)
        .header("x-slack-request-timestamp", now.to_string())
        .header("x-slack-signature", sig)
        .body(Body::from(body.to_owned()))?)
}

fn encode_form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs.iter().copied())
        .finish()
}

#[tokio::test]
async fn slack_slash_command_ask_runs_tools_passes_context_and_posts_in_channel() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = pg_service_on(&pool);
    let seeded =
        seed_chat_project(&pool, &service, "C_INCIDENT", "19:teams-inc@thread.tacv2").await?;
    crate::shared_reads::install();

    let llm = Arc::new(ScriptedLlm::new(vec![
        tool_call_response("call-1", "query_incidents", json!({ "limit": 5 })),
        text_response(
            "INC-42 Checkout API 500s is open [C1] [C99]. <!channel> <script>alert(1)</script>",
        ),
    ]));
    let project_llm = ai_service_on(
        &pool,
        &service,
        Arc::clone(&llm) as Arc<dyn LlmCompletionBackend>,
        false,
    );
    let slack_mock =
        MockHttpServer::start(Arc::new(|_| (StatusCode::OK, json!({ "ok": true })))).await?;

    let app = build_chat_ai_router(
        pool.clone(),
        service,
        project_llm,
        Some(slack_mock.base_url.clone()),
        None,
        None,
        None,
    );

    let response_url = format!("{}/response-url", slack_mock.base_url);
    let body = encode_form(&[
        ("command", "/oneuptime"),
        ("text", "ask why is checkout failing?"),
        ("team_id", &seeded.slack_team_id),
        ("user_id", &seeded.owner_slack_id),
        ("channel_id", "C_INCIDENT"),
        ("response_url", &response_url),
    ]);

    let (status, ack) = send_req(
        &app,
        signed_slack_request(
            "/api/slack/command",
            "application/x-www-form-urlencoded",
            &body,
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ack["response_type"], "ephemeral");
    assert_eq!(ack["text"], "On it… :hourglass_flowing_sand:");

    slack_mock.wait_for_calls(1).await?;
    let calls = slack_mock.calls();
    assert_eq!(calls[0].path, "/response-url");
    let posted: Value = serde_json::from_str(&calls[0].body)?;
    assert_eq!(posted["response_type"], "in_channel");
    let text = posted["text"].as_str().unwrap_or("");
    assert!(
        text.contains("INC-42 Checkout API 500s is open [C1]"),
        "{text}"
    );
    assert!(
        !text.contains("[C99]"),
        "fabricated citation must be stripped: {text}"
    );
    assert!(
        !text.contains("<!channel>"),
        "channel mention must be neutralized: {text}"
    );
    assert!(
        !text.contains("<script>"),
        "HTML tag must be neutralized: {text}"
    );
    assert!(
        text.contains("*Sources*\n• Incidents, last 168h (1 total) (1 row)"),
        "{text}"
    );

    // Verify system prompt sent to LLM had project AI context, channel incident context,
    // Slack action guidance (never "switch modes"), and read-only tools only.
    let llm_calls = llm.captured();
    assert_eq!(
        llm_calls.len(),
        2,
        "expected 1 tool call turn + 1 final answer turn"
    );
    let system_prompt = &llm_calls[0].messages[0].content;
    assert!(
        system_prompt.contains("Checkout owns payments and cart services."),
        "{system_prompt}"
    );
    assert!(
        system_prompt.contains("INC-42 Checkout API 500s"),
        "{system_prompt}"
    );
    assert!(
        system_prompt.contains(&seeded.incident_id.to_string()),
        "{system_prompt}"
    );
    assert!(
        system_prompt.contains("You are answering in Slack, where OneUptime AI only reads."),
        "{system_prompt}"
    );
    assert!(
        system_prompt.contains("declare an incident with `/oneuptime incident <title>`"),
        "{system_prompt}"
    );
    assert!(
        system_prompt.contains("Slack has no modes: never tell them to switch modes."),
        "{system_prompt}"
    );
    let tool_names: Vec<&str> = llm_calls[0]
        .tools
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert!(tool_names.contains(&"query_incidents"), "{tool_names:?}");
    assert!(!tool_names.contains(&"set_up_monitor"), "{tool_names:?}");
    assert!(!tool_names.contains(&"create_workflow"), "{tool_names:?}");

    // Verify LlmLog persisted with feature "Slack ChatOps" and redacted preview.
    let log_row: (String, String) = sqlx::query_as(
        r#"SELECT "feature", COALESCE("requestPrompt", '')
           FROM "LlmLog"
           WHERE "projectId" = $1
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(seeded.project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(log_row.0, "Slack ChatOps");
    assert!(
        log_row.1.contains("Redacted"),
        "chat previews must stay redacted: {}",
        log_row.1
    );

    // Free-form `/oneuptime <question>` without `response_url` answers inline in_channel.
    let inline_body = encode_form(&[
        ("command", "/oneuptime"),
        ("text", "which monitors are healthy?"),
        ("team_id", &seeded.slack_team_id),
        ("user_id", &seeded.owner_slack_id),
    ]);
    let (inline_status, inline_reply) = send_req(
        &app,
        signed_slack_request(
            "/api/slack/command",
            "application/x-www-form-urlencoded",
            &inline_body,
        )?,
    )
    .await?;
    assert_eq!(inline_status, StatusCode::OK);
    assert_eq!(inline_reply["response_type"], "in_channel");
    assert!(inline_reply["text"]
        .as_str()
        .unwrap_or("")
        .contains("INC-42"));

    Ok(())
}

#[tokio::test]
async fn a_question_in_the_channel_of_a_record_is_about_that_record() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = pg_service_on(&pool);
    let seeded = seed_chat_project(&pool, &service, "C_INCIDENT", "19:teams@thread.tacv2").await?;
    let (state, severity) = (Uuid::new_v4(), Uuid::new_v4());
    for (table, columns, values) in [
        ("AlertState", "", ""),
        ("AlertSeverity", r#", "slug""#, ", 'open'"),
        ("ScheduledMaintenanceState", r#", "slug""#, ", 'open'"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "color", "order"{columns})
               VALUES ($1, 1, $2, 'Open', '#ff0000', 1{values})"#
        )))
        .bind(if table == "AlertSeverity" { severity } else { state })
        .bind(seeded.project_id)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
               "alertSeverityId", "alertNumber", "postUpdatesToWorkspaceChannels")
           VALUES ($1, 1, $2, 'CPU high', $3, $4, 7, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(state)
    .bind(severity)
    .bind(json!([{ "id": "C_ALERT" }]))
    .execute(&pool)
    .await?;
    // Of two in one channel, the newest is meant.
    for (number, title, hours_ago) in [(7, "Database upgrade", 1), (6, "Rack move", 2)] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug",
                   "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "createdAt",
                   "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix",
                   "postUpdatesToWorkspaceChannels")
               VALUES ($1, 1, $2, $3, $4, $5, NOW(), NOW() + INTERVAL '2 hours',
                   NOW() - make_interval(hours => $6), $7, $8, $9)"#,
        )
        .bind(Uuid::new_v4())
        .bind(seeded.project_id)
        .bind(title)
        .bind(format!("maintenance-{number}"))
        .bind(state)
        .bind(hours_ago)
        .bind(number)
        .bind(format!("MW-{number}"))
        .bind(json!([{ "id": "C_MAINTENANCE" }]))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug",
               "postUpdatesToWorkspaceChannels")
           VALUES ($1, 1, $2, 'Payments', 'payments', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project_id)
    .bind(json!([{ "id": "C_ON_CALL" }]))
    .execute(&pool)
    .await?;

    let llm = Arc::new(ScriptedLlm::new(vec![text_response("All is well.")]));
    let project_llm = ai_service_on(
        &pool,
        &service,
        Arc::clone(&llm) as Arc<dyn LlmCompletionBackend>,
        false,
    );
    let app = build_chat_ai_router(pool, service, project_llm, None, None, None, None);
    let mut told = Vec::new();
    for channel in [
        "C_INCIDENT",
        "C_ALERT",
        "C_MAINTENANCE",
        "C_ON_CALL",
        "C_GENERAL",
    ] {
        let asked = encode_form(&[
            ("command", "/oneuptime"),
            ("text", "ask what is the latest on this?"),
            ("team_id", &seeded.slack_team_id),
            ("user_id", &seeded.owner_slack_id),
            ("channel_id", channel),
        ]);
        let content_type = "application/x-www-form-urlencoded";
        let asked = signed_slack_request("/api/slack/command", content_type, &asked)?;
        let (status, _) = send_req(&app, asked).await?;
        assert_eq!(status, StatusCode::OK, "{channel}");
        let asked = llm.captured().pop().ok_or("the model was not asked")?;
        let prompt = &asked.messages[0].content;
        let named = prompt
            .split_once("The user is asking in the Slack channel of ")
            .and_then(|(_, rest)| rest.split_once('.'))
            .map(|(named, _)| named.to_owned());
        let meant = prompt
            .split_once("assume they mean this channel's ")
            .and_then(|(_, rest)| rest.split_once('.'))
            .map(|(meant, _)| meant.to_owned());
        assert!(!prompt.contains("Current page context"), "{channel}");
        told.push((channel, named, meant));
    }
    let text = |text: &str| Some(text.to_owned());
    assert_eq!(
        told,
        [
            (
                "C_INCIDENT",
                text(r#"an incident titled "INC-42 Checkout API 500s""#),
                text("incident")
            ),
            (
                "C_ALERT",
                text(r##"an alert titled "#7 CPU high""##),
                text("alert")
            ),
            (
                "C_MAINTENANCE",
                text(r#"a maintenance event titled "MW-7 Database upgrade""#),
                text("maintenance event")
            ),
            (
                "C_ON_CALL",
                text(r#"an on-call policy titled "Payments""#),
                text("on-call policy")
            ),
            ("C_GENERAL", None, None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn slack_mention_and_dm_gather_history_post_and_delete_placeholder() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = pg_service_on(&pool);
    let seeded =
        seed_chat_project(&pool, &service, "C_THREAD_INC", "19:teams-t@thread.tacv2").await?;

    let llm = Arc::new(ScriptedLlm::new(vec![
        text_response("Follow-up answer from thread."),
        text_response("Direct message answer."),
    ]));
    let project_llm = ai_service_on(
        &pool,
        &service,
        Arc::clone(&llm) as Arc<dyn LlmCompletionBackend>,
        false,
    );

    let post_counter = Arc::new(AtomicUsize::new(0));
    let post_counter_clone = Arc::clone(&post_counter);
    let slack_mock = MockHttpServer::start(Arc::new(move |call| match call.path.as_str() {
        "/conversations.replies" => (
            StatusCode::OK,
            json!({
                "ok": true,
                "messages": [
                    { "user": "U_OWNER", "text": "<@U_BOT> First question?", "ts": "100.000" },
                    { "bot_id": "B_BOT", "text": "Looking into it… :hourglass_flowing_sand:", "ts": "100.500" },
                    { "user": "U_BOT", "text": "First answer.", "ts": "101.000" },
                    { "user": "U_OWNER", "text": "<@U_BOT> What happened next?", "ts": "102.000" }
                ]
            }),
        ),
        "/conversations.history" => (
            StatusCode::OK,
            json!({
                "ok": true,
                // Slack returns newest-first; handler must reverse to oldest-first.
                "messages": [
                    { "user": "U_OWNER", "text": "Live DM question", "ts": "202.000" },
                    { "bot_id": "B_BOT", "text": "Earlier DM answer", "ts": "201.000" },
                    { "user": "U_OWNER", "text": "Earlier DM question", "ts": "200.000" }
                ]
            }),
        ),
        "/chat.postMessage" => {
            let n = post_counter_clone.fetch_add(1, Ordering::SeqCst) + 1;
            (StatusCode::OK, json!({ "ok": true, "ts": format!("900.{n:03}") }))
        }
        "/chat.delete" => (StatusCode::OK, json!({ "ok": true })),
        _ => (StatusCode::OK, json!({ "ok": true })),
    }))
    .await?;

    let app = build_chat_ai_router(
        pool,
        service,
        project_llm,
        Some(slack_mock.base_url.clone()),
        None,
        None,
        None,
    );

    // 1. Thread @mention inside incident channel.
    let mention_event = json!({
        "type": "event_callback",
        "team_id": seeded.slack_team_id,
        "event": {
            "type": "app_mention",
            "user": seeded.owner_slack_id,
            "channel": "C_THREAD_INC",
            "thread_ts": "100.000",
            "ts": "102.000",
            "text": "<@U_BOT> What happened next?"
        }
    });
    let (status, _) = send_req(
        &app,
        signed_slack_request(
            "/api/slack/events",
            "application/json",
            &mention_event.to_string(),
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // Expect: placeholder post + conversations.replies + answer post + chat.delete = 4 calls.
    slack_mock.wait_for_calls(4).await?;
    let mention_calls = slack_mock.calls();
    assert_eq!(mention_calls[0].path, "/chat.postMessage");
    assert_eq!(mention_calls[1].path, "/conversations.replies");
    let ph_body: Value = serde_json::from_str(&mention_calls[0].body)?;
    assert_eq!(ph_body["text"], "Looking into it… :hourglass_flowing_sand:");
    assert_eq!(ph_body["thread_ts"], "100.000");
    assert_eq!(mention_calls[2].path, "/chat.postMessage");
    let ans_body: Value = serde_json::from_str(&mention_calls[2].body)?;
    assert_eq!(ans_body["text"], "Follow-up answer from thread.");
    assert_eq!(mention_calls[3].path, "/chat.delete");
    let del_body: Value = serde_json::from_str(&mention_calls[3].body)?;
    assert_eq!(del_body["ts"], "900.001");

    // Verify LLM received prior turns without transient ack and without duplicate triggering message.
    let llm_calls = llm.captured();
    assert_eq!(llm_calls.len(), 1);
    let msgs = &llm_calls[0].messages;
    assert_eq!(msgs.len(), 4, "system + 2 history turns + live question");
    assert!(msgs[0].content.contains("INC-42 Checkout API 500s"));
    assert_eq!(msgs[1].content, "First question?");
    assert_eq!(msgs[2].content, "First answer.");
    assert_eq!(msgs[3].content, "What happened next?");

    // 2. Direct message follow-up (`channel_type: "im"`).
    let dm_event = json!({
        "type": "event_callback",
        "team_id": seeded.slack_team_id,
        "event": {
            "type": "message",
            "channel_type": "im",
            "user": seeded.owner_slack_id,
            "channel": "D_DIRECT",
            "ts": "202.000",
            "text": "Live DM question"
        }
    });
    let (dm_status, _) = send_req(
        &app,
        signed_slack_request(
            "/api/slack/events",
            "application/json",
            &dm_event.to_string(),
        )?,
    )
    .await?;
    assert_eq!(dm_status, StatusCode::OK);

    slack_mock.wait_for_calls(8).await?;
    let all_calls = slack_mock.calls();
    assert_eq!(all_calls[5].path, "/conversations.history");
    assert_eq!(all_calls[7].path, "/chat.delete");

    let dm_llm = &llm.captured()[1];
    assert!(
        !dm_llm.messages[0]
            .content
            .contains("Current channel context"),
        "DM has no channel record context"
    );
    assert_eq!(dm_llm.messages[1].content, "Earlier DM question");
    assert_eq!(dm_llm.messages[2].content, "Earlier DM answer");
    assert_eq!(dm_llm.messages[3].content, "Live DM question");

    Ok(())
}

#[tokio::test]
async fn microsoft_teams_personal_channel_ai_store_compliance_and_feedback() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = pg_service_on(&pool);
    let teams_channel = "19:teams-inc-chan@thread.tacv2";
    let seeded = seed_chat_project(&pool, &service, "C_SLACK_X", teams_channel).await?;
    crate::shared_reads::install();

    let llm = Arc::new(ScriptedLlm::new(vec![
        // Personal chat: 1 tool call + final answer containing fenced <script>
        tool_call_response("call-t1", "query_incidents", json!({ "limit": 5 })),
        text_response("Personal finding [C1]:\n```html\n<script>alert(1)</script>\n```"),
        // Channel mention: direct answer
        text_response("Channel finding about INC-42."),
    ]));
    let project_llm = ai_service_on(
        &pool,
        &service,
        Arc::clone(&llm) as Arc<dyn LlmCompletionBackend>,
        false,
    );

    let bot_post_counter = Arc::new(AtomicUsize::new(0));
    let bot_post_counter_clone = Arc::clone(&bot_post_counter);
    let bot_framework = MockHttpServer::start(Arc::new(move |call| {
        if call.method == "POST" {
            let n = bot_post_counter_clone.fetch_add(1, Ordering::SeqCst) + 1;
            (StatusCode::OK, json!({ "id": format!("teams-msg-{n}") }))
        } else if call.path == "/v3/teams/team-123" {
            (StatusCode::OK, json!({ "aadGroupId": "graph-team-123" }))
        } else {
            (StatusCode::OK, json!({}))
        }
    }))
    .await?;

    let graph_mock = MockHttpServer::start(Arc::new(|call| {
        if call.path.contains("/chats/") {
            (
                StatusCode::OK,
                json!({
                    "value": [
                        {
                            "id": "p-msg-live",
                            "createdDateTime": "2026-01-01T00:03:00Z",
                            "from": { "user": { "id": "u1" } },
                            "body": { "content": "<p>which incidents are open?</p>" }
                        },
                        {
                            "id": "p-msg-ack",
                            "createdDateTime": "2026-01-01T00:02:30Z",
                            "from": { "application": { "id": BOT_APP_ID } },
                            "body": { "content": "Looking into it…" }
                        },
                        {
                            "id": "p-msg-2",
                            "createdDateTime": "2026-01-01T00:02:00Z",
                            "from": { "application": { "id": BOT_APP_ID } },
                            "body": { "content": "<p>All monitors were green earlier.</p>" }
                        },
                        {
                            "id": "p-msg-1",
                            "createdDateTime": "2026-01-01T00:01:00Z",
                            "from": { "user": { "id": "u1" } },
                            "body": { "content": "<p>How are monitors looking?</p>" }
                        }
                    ]
                }),
            )
        } else if call.path.ends_with("/replies") {
            (
                StatusCode::OK,
                json!({
                    "value": [
                        {
                            "id": "c-reply-1",
                            "createdDateTime": "2026-01-01T01:02:00Z",
                            "from": { "application": { "id": BOT_APP_ID } },
                            "body": { "content": "<p>Looking into Checkout now.</p>" }
                        }
                    ]
                }),
            )
        } else {
            (
                StatusCode::OK,
                json!({
                    "id": "1700001",
                    "createdDateTime": "2026-01-01T01:01:00Z",
                    "from": { "user": { "id": "u1" } },
                    "body": { "content": "<at>OneUptime</at> Checkout alert fired" }
                }),
            )
        }
    }))
    .await?;

    let feedback_slack =
        MockHttpServer::start(Arc::new(|_| (StatusCode::OK, json!({ "ok": true })))).await?;
    let keys = bot_keys().await?;
    let verifier = Arc::new(BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        BOT_APP_ID,
        Some(format!("{}/openid", keys.openid.base_url)),
    ));
    let jwt = bot_token(&keys.key_pair, BOT_APP_ID)?;

    let app = build_chat_ai_router(
        pool.clone(),
        service.clone(),
        project_llm,
        Some(feedback_slack.base_url.clone()),
        Some(graph_mock.base_url.clone()),
        Some(verifier),
        Some(format!("{}/ai-feedback", feedback_slack.base_url)),
    );

    // 1. Personal 1:1 chat message -> typing indicator + Graph chat history + AI-labeled reply.
    let personal_activity = json!({
        "type": "message",
        "id": "p-msg-live",
        "channelId": "msteams",
        "serviceUrl": bot_framework.base_url,
        "from": { "id": "29:u1", "aadObjectId": seeded.owner_teams_id, "name": "Alice Owner" },
        "recipient": { "id": BOT_APP_ID, "name": "OneUptime" },
        "conversation": {
            "id": "19:personal-chat@unq.gbl.spaces",
            "conversationType": "personal",
            "tenantId": seeded.teams_tenant_id
        },
        "channelData": { "tenant": { "id": seeded.teams_tenant_id } },
        "text": "which incidents are open?"
    });
    let (status, _) = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(personal_activity.to_string()))?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // A question is answered behind the request that brought it. Nobody wrote in this chat
    // before, so the bot asks who is in it.
    bot_framework.wait_for_calls(3).await?;
    let bf_calls = bot_framework.calls();
    assert_eq!(
        bf_calls.len(),
        3,
        "expected who is in the chat + typing + AI answer activity"
    );
    assert_eq!(bf_calls[0].method, "GET");
    let asked = &bf_calls[0].path;
    assert!(asked.ends_with("/pagedmembers"), "{asked}");
    let typing_payload: Value = serde_json::from_str(&bf_calls[1].body)?;
    assert_eq!(typing_payload["type"], "typing");

    let answer_payload: Value = serde_json::from_str(&bf_calls[2].body)?;
    assert_eq!(answer_payload["type"], "message");
    assert_eq!(
        answer_payload["entities"][0]["type"],
        "https://schema.org/Message"
    );
    assert_eq!(answer_payload["entities"][0]["@type"], "Message");
    assert_eq!(
        answer_payload["entities"][0]["@context"],
        "https://schema.org"
    );
    assert_eq!(
        answer_payload["entities"][0]["additionalType"],
        json!(["AIGeneratedContent"])
    );
    assert_eq!(
        answer_payload["channelData"]["feedbackLoop"]["type"],
        "default"
    );
    let answer_text = answer_payload["text"].as_str().unwrap_or("");
    assert!(
        !answer_text.contains("<script>"),
        "fenced HTML must be neutralized in Teams: {answer_text}"
    );
    assert!(
        answer_text.contains("**Sources**\n• Incidents, last 168h (1 total) (1 row)"),
        "{answer_text}"
    );
    assert!(
        answer_text.contains("_Written by OneUptime AI, which can make mistakes: check important details before you act on them. Use 👎 to report an answer that is wrong or inappropriate._"),
        "{answer_text}"
    );

    // Check Teams prompt guidance & Graph personal history passed to LLM.
    let personal_llm = &llm.captured()[0];
    assert!(personal_llm.messages[0]
        .content
        .contains("You are answering in Microsoft Teams, where OneUptime AI only reads."));
    assert!(personal_llm.messages[0]
        .content
        .contains("Microsoft Teams has no modes: never tell them to switch modes."));
    assert!(personal_llm.messages[0]
        .content
        .contains("typed to the OneUptime bot;"));
    assert_eq!(
        personal_llm.messages[1].content,
        "How are monitors looking?"
    );
    assert_eq!(
        personal_llm.messages[2].content,
        "All monitors were green earlier."
    );
    assert_eq!(
        personal_llm.messages[3].content,
        "which incidents are open?"
    );

    // 2. Channel mention -> "Looking into it…" placeholder replaced in place via PUT! From here
    // on the installation goes by a name of its own.
    ou_notifications::set_installation_brand(Arc::new(|| ou_notifications::InstallationBrand {
        product_name: Some("Acme Ops".to_owned()),
        ..Default::default()
    }));
    let channel_activity = json!({
        "type": "message",
        "id": "c-msg-live",
        "channelId": "msteams",
        "serviceUrl": bot_framework.base_url,
        "from": { "id": "29:u1", "aadObjectId": seeded.owner_teams_id, "name": "Alice Owner" },
        "recipient": { "id": BOT_APP_ID, "name": "OneUptime" },
        "conversation": {
            "id": format!("{teams_channel};messageid=1700001"),
            "conversationType": "channel",
            "tenantId": seeded.teams_tenant_id
        },
        "channelData": {
            "tenant": { "id": seeded.teams_tenant_id },
            "team": { "id": "team-123" },
            "channel": { "id": teams_channel }
        },
        "entities": [{
            "type": "mention",
            "mentioned": { "id": BOT_APP_ID, "name": "OneUptime" },
            "text": "<at id=\"0\">OneUptime</at>"
        }],
        "text": "<at id=\"0\">OneUptime</at> why is checkout failing?"
    });
    let (ch_status, _) = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(channel_activity.to_string()))?,
    )
    .await?;
    assert_eq!(ch_status, StatusCode::OK);

    bot_framework.wait_for_calls(7).await?;
    let bf_calls_after = bot_framework.calls();
    assert_eq!(
        bf_calls_after.len(),
        7,
        "expected team-details backfill GET + placeholder POST + team-details GET + in-place PUT update: {bf_calls_after:?}"
    );
    assert_eq!(bf_calls_after[3].method, "GET");
    assert_eq!(bf_calls_after[3].path, "/v3/teams/team-123");
    assert_eq!(bf_calls_after[4].method, "POST");
    let ph_payload: Value = serde_json::from_str(&bf_calls_after[4].body)?;
    assert_eq!(ph_payload["text"], "Looking into it…");
    assert_eq!(bf_calls_after[6].method, "PUT");
    assert!(
        bf_calls_after[6].path.ends_with("/activities/teams-msg-3"),
        "{}",
        bf_calls_after[6].path
    );
    let updated_payload: Value = serde_json::from_str(&bf_calls_after[6].body)?;
    assert_eq!(
        updated_payload["entities"][0]["additionalType"],
        json!(["AIGeneratedContent"])
    );
    let updated_text = updated_payload["text"].as_str().unwrap_or("");
    assert!(updated_text.contains("Channel finding about INC-42."));
    assert!(
        updated_text.contains("_Written by Acme Ops AI, which can make mistakes"),
        "{updated_text}"
    );

    // Verify channel thread history + incident record context reached LLM.
    let ch_llm = &llm.captured()[2];
    assert!(ch_llm.messages[0]
        .content
        .contains("INC-42 Checkout API 500s"));
    assert!(ch_llm.messages[0]
        .content
        .contains("typed to the Acme Ops bot;"));
    assert_eq!(ch_llm.messages[1].content, "Checkout alert fired");
    assert_eq!(ch_llm.messages[2].content, "Looking into Checkout now.");
    assert_eq!(ch_llm.messages[3].content, "why is checkout failing?");
    let told = &ch_llm.messages[0].content;
    let place = "in the Microsoft Teams channel of an incident titled \"INC-42 Checkout API 500s\"";
    assert!(told.contains(place), "{told}");

    let graph_calls = graph_mock.calls();
    assert!(
        graph_calls
            .iter()
            .any(|c| c.path.contains("/chats/") && c.query.as_deref() == Some("$top=20")),
        "expected Graph 1:1 chat history call with $top=20: {graph_calls:?}"
    );
    assert!(
        graph_calls.iter().any(|c| {
            c.path.contains("/teams/graph-team-123/")
                && c.path.ends_with("/replies")
                && c.query.as_deref() == Some("$top=20")
        }),
        "expected Graph thread replies call with $top=20: {graph_calls:?}"
    );

    // 3. Connect a SECOND project to the same tenant; verify feedback on `teams-msg-3` still
    // resolves the FIRST project (`Checkout Prod`) from cache (`rememberAnswerProject`)!
    let other_project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Other Project', $2)"#,
    )
    .bind(other_project)
    .bind(format!("other-{}", other_project.simple()))
    .execute(&pool)
    .await?;
    let project_token_table = ou_db_pg::find_table("WorkspaceProjectAuthToken")
        .ok_or("WorkspaceProjectAuthToken table missing")?;
    let mut other_tok = Map::new();
    other_tok.insert("projectId".to_owned(), json!(other_project));
    other_tok.insert("workspaceType".to_owned(), json!("MicrosoftTeams"));
    other_tok.insert(
        "workspaceProjectId".to_owned(),
        json!(seeded.teams_tenant_id),
    );
    other_tok.insert("authToken".to_owned(), json!("other-tok"));
    other_tok.insert(
        "miscData".to_owned(),
        json!({ "tenantId": seeded.teams_tenant_id }),
    );
    let _ = service
        .create(
            project_token_table,
            other_tok,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    let feedback_invoke = json!({
        "type": "invoke",
        "name": "message/submitAction",
        "channelId": "msteams",
        "replyToId": "teams-msg-3",
        "from": { "name": "Alice Owner" },
        "conversation": {
            "id": format!("{teams_channel};messageid=1700001"),
            "conversationType": "channel",
            "tenantId": seeded.teams_tenant_id
        },
        "value": {
            "actionName": "feedback",
            "actionValue": {
                "reaction": "dislike",
                "feedback": "{\"feedbackText\":\"Wrong metric\"}"
            }
        }
    });
    let (fb_status, _) = send_req(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(feedback_invoke.to_string()))?,
    )
    .await?;
    assert_eq!(fb_status, StatusCode::OK);
    let fb_calls = feedback_slack.calls();
    assert_eq!(fb_calls.len(), 1);
    assert!(
        fb_calls[0].body.contains(&seeded.project_id.to_string()),
        "feedback must name the remembered project {}: {}",
        seeded.project_id,
        fb_calls[0].body
    );
    assert!(
        fb_calls[0].body.contains("Checkout Prod"),
        "{}",
        fb_calls[0].body
    );

    Ok(())
}

#[tokio::test]
async fn refusals_before_placeholder_private_isolation_and_stop_note() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = pg_service_on(&pool);
    let seeded =
        seed_chat_project(&pool, &service, "C_PUBLIC", "19:teams-pub@thread.tacv2").await?;
    crate::shared_reads::install();

    // Seed a PRIVATE incident linked to channel C_PRIVATE (Bob Member is NOT on this incident).
    let private_inc_id = Uuid::new_v4();
    let state_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 LIMIT 1"#)
            .bind(seeded.project_id)
            .fetch_one(&pool)
            .await?;
    let severity_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(seeded.project_id)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "description", "slug",
               "currentIncidentStateId", "incidentSeverityId",
               "incidentNumber", "incidentNumberWithPrefix",
               "isPrivate", "postUpdatesToWorkspaceChannels"
           )
           VALUES ($1, 1, $2, 'TOP SECRET Security Breach', 'Private details', $3, $4, $5, 99, 'INC-99', true, $6)"#,
    )
    .bind(private_inc_id)
    .bind(seeded.project_id)
    .bind(format!("priv-{}", private_inc_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .bind(json!([{ "id": "C_PRIVATE", "workspaceType": "Slack" }]))
    .execute(&pool)
    .await?;

    // 1. Private incident isolation: non-owner member asking in C_PRIVATE never gets private title in prompt!
    let llm_private = Arc::new(ScriptedLlm::new(vec![text_response(
        "I have no private context.",
    )]));
    let project_llm_private = ai_service_on(
        &pool,
        &service,
        Arc::clone(&llm_private) as Arc<dyn LlmCompletionBackend>,
        false,
    );
    let app_private = build_chat_ai_router(
        pool.clone(),
        Arc::clone(&service),
        project_llm_private,
        None,
        None,
        None,
        None,
    );
    let priv_body = encode_form(&[
        ("command", "/oneuptime"),
        ("text", "ask what is this incident?"),
        ("team_id", &seeded.slack_team_id),
        ("user_id", &seeded.member_slack_id),
        ("channel_id", "C_PRIVATE"),
    ]);
    let (status, _) = send_req(
        &app_private,
        signed_slack_request(
            "/api/slack/command",
            "application/x-www-form-urlencoded",
            &priv_body,
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let prompt = &llm_private.captured()[0].messages[0].content;
    assert!(
        !prompt.contains("TOP SECRET Security Breach"),
        "must never leak private incident: {prompt}"
    );
    assert!(!prompt.contains(&private_inc_id.to_string()), "{prompt}");

    // 2. Run-limit stop note (`aiRunMaxToolCalls = 1`): link to Dashboard settings stays intact!
    sqlx::query(r#"UPDATE "Project" SET "aiRunMaxToolCalls" = 1 WHERE "_id" = $1"#)
        .bind(seeded.project_id)
        .execute(&pool)
        .await?;
    let llm_limited = Arc::new(ScriptedLlm::new(vec![
        tool_call_response("c1", "query_incidents", json!({ "limit": 5 })),
        tool_call_response("c2", "query_monitors", json!({ "limit": 5 })),
        text_response("Partial answer after tool limit [C1]."),
    ]));
    let project_llm_limited = ai_service_on(
        &pool,
        &service,
        Arc::clone(&llm_limited) as Arc<dyn LlmCompletionBackend>,
        false,
    );
    let app_limited = build_chat_ai_router(
        pool.clone(),
        Arc::clone(&service),
        project_llm_limited,
        None,
        None,
        None,
        None,
    );
    let limit_body = encode_form(&[
        ("command", "/oneuptime"),
        ("text", "ask check everything"),
        ("team_id", &seeded.slack_team_id),
        ("user_id", &seeded.owner_slack_id),
    ]);
    let (lim_status, lim_reply) = send_req(
        &app_limited,
        signed_slack_request(
            "/api/slack/command",
            "application/x-www-form-urlencoded",
            &limit_body,
        )?,
    )
    .await?;
    assert_eq!(lim_status, StatusCode::OK);
    let lim_text = lim_reply["text"].as_str().unwrap_or("");
    assert!(
        lim_text.contains(&format!(
            "{DASHBOARD_URL}/{}/settings/ai-features#LimitsPerRun",
            seeded.project_id
        )),
        "stop note must retain clickable settings link: {lim_text}"
    );

    // 3. AI disabled (`enableAi = false`): refused BEFORE placeholder with ZERO LLM calls!
    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = false, "aiRunMaxToolCalls" = NULL WHERE "_id" = $1"#,
    )
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;
    let llm_zero = Arc::new(ScriptedLlm::new(vec![text_response("should never run")]));
    let project_llm_zero = ai_service_on(
        &pool,
        &service,
        Arc::clone(&llm_zero) as Arc<dyn LlmCompletionBackend>,
        true,
    );
    let bot_framework =
        MockHttpServer::start(Arc::new(|_| (StatusCode::OK, json!({ "id": "m1" })))).await?;
    let keys = bot_keys().await?;
    let verifier = Arc::new(BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        BOT_APP_ID,
        Some(format!("{}/openid", keys.openid.base_url)),
    ));
    let jwt = bot_token(&keys.key_pair, BOT_APP_ID)?;
    let app_disabled = build_chat_ai_router(
        pool.clone(),
        Arc::clone(&service),
        Arc::clone(&project_llm_zero),
        None,
        None,
        Some(verifier),
        None,
    );

    let (dis_status, dis_reply) = send_req(
        &app_disabled,
        signed_slack_request(
            "/api/slack/command",
            "application/x-www-form-urlencoded",
            &limit_body,
        )?,
    )
    .await?;
    assert_eq!(dis_status, StatusCode::OK);
    assert_eq!(dis_reply["response_type"], "ephemeral");
    let dis_text = dis_reply["text"].as_str().unwrap_or("");
    assert!(dis_text.contains(AI_DISABLED_MESSAGE), "{dis_text}");
    assert!(dis_text.contains("`/oneuptime help`"), "{dis_text}");
    assert!(
        llm_zero.captured().is_empty(),
        "disabled project must make zero LLM calls"
    );

    // Teams channel refusal must send refusal directly with NO placeholder!
    let teams_msg = json!({
        "type": "message",
        "id": "m-dis",
        "channelId": "msteams",
        "serviceUrl": bot_framework.base_url,
        "from": { "aadObjectId": seeded.owner_teams_id },
        "recipient": { "id": BOT_APP_ID, "name": "OneUptime" },
        "conversation": {
            "id": "19:teams-pub@thread.tacv2;messageid=100",
            "conversationType": "channel",
            "tenantId": seeded.teams_tenant_id
        },
        "channelData": { "tenant": { "id": seeded.teams_tenant_id } },
        "entities": [{
            "type": "mention",
            "mentioned": { "id": BOT_APP_ID, "name": "OneUptime" },
            "text": "<at>OneUptime</at>"
        }],
        "text": "<at>OneUptime</at> are any monitors down?"
    });
    let (t_status, _) = send_req(
        &app_disabled,
        Request::builder()
            .method(Method::POST)
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(teams_msg.to_string()))?,
    )
    .await?;
    assert_eq!(t_status, StatusCode::OK);
    bot_framework.wait_for_calls(1).await?;
    let t_calls = bot_framework.calls();
    assert_eq!(
        t_calls.len(),
        1,
        "must post refusal directly without placeholder: {t_calls:?}"
    );
    let t_body: Value = serde_json::from_str(&t_calls[0].body)?;
    let t_text = t_body["text"].as_str().unwrap_or("");
    assert!(t_text.contains(AI_DISABLED_MESSAGE), "{t_text}");
    assert!(
        t_text.contains("Type **help** to see the other commands."),
        "{t_text}"
    );

    // 4. AI credits used up (enableAi = true, billed global provider, balance = 0): refused before placeholder!
    sqlx::query(
        r#"UPDATE "Project" SET "enableAi" = true, "aiCurrentBalanceInUSDCents" = 0 WHERE "_id" = $1"#,
    )
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "LlmProvider" SET "isGlobalLlm" = true, "costPerMillionTokensInUSDCents" = 100 WHERE "projectId" = $1"#,
    )
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let credits_body = encode_form(&[
        ("command", "/oneuptime"),
        ("text", "ask check credits now?"),
        ("team_id", &seeded.slack_team_id),
        ("user_id", &seeded.owner_slack_id),
    ]);
    let (cred_status, cred_reply) = send_req(
        &app_disabled,
        signed_slack_request(
            "/api/slack/command",
            "application/x-www-form-urlencoded",
            &credits_body,
        )?,
    )
    .await?;
    assert_eq!(cred_status, StatusCode::OK);
    assert_eq!(cred_reply["response_type"], "ephemeral", "{cred_reply}");
    let cred_text = cred_reply["text"].as_str().unwrap_or("");
    assert!(
        cred_text.contains(PROJECT_AI_CREDITS_USED_UP_MESSAGE),
        "{cred_text}"
    );
    assert!(
        llm_zero.captured().is_empty(),
        "zero-credits project must make zero LLM calls"
    );

    // 5. Project daily AI token limit reached: refused BEFORE placeholder with ZERO LLM calls!
    sqlx::query(
        r#"UPDATE "Project"
           SET "aiCurrentBalanceInUSDCents" = 5000,
               "aiDailyTokenLimit" = 50
           WHERE "_id" = $1"#,
    )
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;
    let llm_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmLog" ("_id", "version", "projectId", "status", "totalTokens", "feature")
           VALUES ($1, 1, $2, 'Success', 200, 'Slack ChatOps')"#,
    )
    .bind(llm_log_id)
    .bind(seeded.project_id)
    .execute(&pool)
    .await?;

    let daily_body = encode_form(&[
        ("command", "/oneuptime"),
        ("text", "ask check daily limit?"),
        ("team_id", &seeded.slack_team_id),
        ("user_id", &seeded.owner_slack_id),
    ]);
    let (daily_status, daily_reply) = send_req(
        &app_disabled,
        signed_slack_request(
            "/api/slack/command",
            "application/x-www-form-urlencoded",
            &daily_body,
        )?,
    )
    .await?;
    assert_eq!(daily_status, StatusCode::OK);
    assert_eq!(daily_reply["response_type"], "ephemeral", "{daily_reply}");
    let daily_text = daily_reply["text"].as_str().unwrap_or("");
    assert!(
        daily_text
            .to_ascii_lowercase()
            .contains("reached its daily ai token limit"),
        "{daily_text}"
    );
    assert!(daily_text.contains("`/oneuptime help`"), "{daily_text}");
    assert!(
        llm_zero.captured().is_empty(),
        "daily-limit-reached project must make zero LLM calls"
    );

    Ok(())
}

/// Regression for #16409: `ProjectScopedToolExecutor::with_telemetry_read_scopes` forwards
/// live `TelemetryReadScopes` through `for_viewer(...)` so label-scoped ChatOps users can
/// query telemetry for their permitted services while hidden services stay filtered out.
#[tokio::test]
async fn chat_ops_label_scoped_viewer_queries_permitted_telemetry_through_for_viewer() -> TestResult
{
    struct FixedServiceScopes {
        allowed: Vec<String>,
    }

    #[async_trait]
    impl TelemetryReadScopes for FixedServiceScopes {
        async fn read_scope(
            &self,
            _props: &InteractionProps,
            _table: &str,
        ) -> Result<TelemetryScope, String> {
            Ok(TelemetryScope {
                readable_ids: Some(self.allowed.clone()),
                blocked_ids: Vec::new(),
            })
        }
    }

    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (ch_db, clickhouse) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "LogItemV3",
            "SecurityEventItemV1",
            "ProfileItemV3",
            "ProfileSampleItemV3",
            "ProfileStackV1",
        ])
        .await?
    );
    crate::shared_reads::install();

    let project_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'ChatOps Scope', $1) RETURNING "_id""#,
    )
    .bind(format!("chatops-scope-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let user_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, "isEmailVerified") VALUES (1, $1, $2, TRUE) RETURNING "_id""#,
    )
    .bind(format!("chatops-{}@example.com", Uuid::new_v4().simple()))
    .bind(format!("chatops-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let allowed_label: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Label" (version, "projectId", name, slug, color) VALUES (1, $1, 'Checkout', $2, '#00ff00') RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("checkout-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let allowed_svc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, 'checkout', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("checkout-svc-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    let hidden_svc: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Service" (version, "projectId", name, slug) VALUES (1, $1, 'payroll', $2) RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!("payroll-svc-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(allowed_svc)
        .bind(allowed_label)
        .execute(&pool)
        .await?;

    let at = Utc::now() - chrono::Duration::minutes(2);
    let ch_ts = at.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
    let ch_created = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let nanos = at.timestamp_nanos_opt().unwrap_or(0);
    let log_rows = format!(
        "{}\n{}\n",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": allowed_svc.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": ch_ts,
            "timeUnixNano": nanos,
            "severityText": "ERROR",
            "severityNumber": 17,
            "traceId": "",
            "spanId": "",
            "body": "checkout payment timeout",
            "attributes": {},
            "entityKeys": [],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": ch_created,
        }),
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": hidden_svc.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": ch_ts,
            "timeUnixNano": nanos,
            "severityText": "ERROR",
            "severityNumber": 17,
            "traceId": "",
            "spanId": "",
            "body": "payroll confidential leak",
            "attributes": {},
            "entityKeys": [],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": ch_created,
        })
    );
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", log_rows.as_bytes())
        .await?;
    for (service, user) in [(allowed_svc, "alice"), (hidden_svc, "bob")] {
        crate::shared_reads::store_sign_in(&clickhouse, project_id, service, user).await?;
    }
    clickhouse
        .execute(&format!(
            "INSERT INTO ProfileSampleItemV3 (_id, createdAt, projectId, primaryEntityId, \
             profileId, time, retentionDate, stacktrace, stacktraceHash, frameTypes, value, \
             profileType) \
             SELECT toString(generateUUIDv4()), now(), '{project_id}', service, 'one', \
             now64(3) - INTERVAL 2 MINUTE, toDateTime('2099-01-01 00:00:00'), \
             [concat(function, '@src/app.ts:1')], function, ['js'], 10, 'cpu' \
             FROM values('service String, function String', \
             ('{allowed_svc}', 'priceCart'), ('{hidden_svc}', 'paySalaries'))"
        ))
        .await?;

    let server = ch_db.server();
    let ch_client: Arc<dyn ClickHouseQueryClient> = Arc::new(HttpClickHouseQueryClient::new(
        server.base_url.clone(),
        server.username.clone(),
        server.password.clone(),
        ch_db.database(),
    )?);
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    // A viewer who reads logs, security events, profiles and services only of `allowed_label`.
    let mut viewer_props = InteractionProps {
        is_root: false,
        is_master_admin: false,
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    viewer_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: [
                "ReadTelemetryServiceLog",
                "ReadSecurityEvent",
                "ReadTelemetryServiceProfiles",
                "ReadService",
            ]
            .into_iter()
            .map(|perm| UserPermission {
                permission: perm.to_string(),
                label_ids: vec![allowed_label.to_string()],
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            })
            .collect(),
            is_sso_sign_in_awaited: false,
        },
    );

    // Without TelemetryReadScopes wired -> fails closed with TELEMETRY_NOT_HELD_MESSAGE.
    let unwired = ProjectScopedToolExecutor::new(pool.clone(), Some(Arc::clone(&ch_client)));
    let unwired_viewer = unwired
        .for_viewer(Arc::clone(&pg_service), viewer_props.clone(), project_id)
        .ok_or("expected viewer executor")?;
    let project = project_id.to_string();
    let unwired_res = unwired_viewer
        .execute_observability_tool(&project, "get_profile_hotspots", &Map::new())
        .await;
    let unwired_failed = match &unwired_res {
        Err(err) => err.contains(TELEMETRY_NOT_HELD_MESSAGE),
        Ok(outcome) => !outcome.success && outcome.text.contains(TELEMETRY_NOT_HELD_MESSAGE),
    };
    assert!(
        unwired_failed,
        "unwired executor must fail closed for label-scoped viewer: {unwired_res:?}"
    );

    // With TelemetryReadScopes wired, the permitted service's profiles are read, and no other's.
    let scopes: Arc<dyn TelemetryReadScopes> = Arc::new(FixedServiceScopes {
        allowed: vec![allowed_svc.to_string()],
    });
    let wired = ProjectScopedToolExecutor::new(pool.clone(), Some(Arc::clone(&ch_client)))
        .with_telemetry_read_scopes(scopes);
    let wired_viewer = wired
        .for_viewer(Arc::clone(&pg_service), viewer_props, project_id)
        .ok_or("expected viewer executor")?;
    let outcome = wired_viewer
        .execute_observability_tool(&project, "get_profile_hotspots", &Map::new())
        .await
        .map_err(|err| format!("wired label-scoped viewer failed: {err}"))?;
    assert!(outcome.success, "expected success: {outcome:?}");
    let body: Value = serde_json::from_str(&outcome.text)?;
    assert_eq!(
        body["hotspots"][0]["function"],
        json!("priceCart"),
        "{body}"
    );
    assert!(
        !outcome.text.contains("paySalaries"),
        "hidden service must never leak: {body}"
    );

    // What is shared with the MCP server is read where the viewer's labels are looked up already:
    // it needs no TelemetryReadScopes to leave the hidden service out.
    let people = Map::from_iter([("values".to_string(), json!(["alice", "bob"]))]);
    for viewer in [&unwired_viewer, &wired_viewer] {
        let outcome = viewer
            .execute_observability_tool(&project, "search_logs", &Map::new())
            .await
            .map_err(|err| format!("label-scoped viewer search_logs failed: {err}"))?;
        assert!(outcome.success, "expected success: {outcome:?}");
        assert_eq!(
            crate::shared_reads::fields(&outcome.text, "body"),
            ["checkout payment timeout"],
            "hidden service log must never leak: {}",
            outcome.text
        );
        let outcome = viewer
            .execute_observability_tool(&project, "security_entity_activity", &people)
            .await
            .map_err(|err| format!("label-scoped viewer entity activity failed: {err}"))?;
        assert!(outcome.success, "expected success: {outcome:?}");
        assert_eq!(
            crate::shared_reads::fields(&outcome.text, "events"),
            ["1", "0"],
            "hidden service's events must never leak: {}",
            outcome.text
        );
    }

    Ok(())
}
