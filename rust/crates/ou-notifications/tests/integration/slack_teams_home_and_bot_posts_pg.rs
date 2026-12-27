//! Live PostgreSQL + mock workspace server integration tests covering:
//! - `slack_home` (multi-project selection, summary, `refresh_after_connect`)
//! - `router::slack_handlers` & `router::workspace_common` (events, reactions/pins, AI Q&A,
//!   block actions, overflow, Home switching, modals, playbook & remediation approvals, slash
//!   commands, external options load)
//! - `router::teams_handlers` & `operator_slack` (installation/conversation updates, Bot
//!   Framework invokes & submits, Teams AI channel/DM history & placeholder updates, Teams AI
//!   feedback -> operator Slack webhook, operator Slack notices & click-ID attribution)
//! - `slack::SlackClient`, `teams::MicrosoftTeamsClient`, and `workspace_bot_posts` (create,
//!   invite, lookup, name, topic, update, archive, channel existence, Mattermost/Matrix/Teams/
//!   Slack edge cases & SSRF refusal)
//! - `microsoft_teams_reaction_notes` & `teams_message_markdown`

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_markdown::FeedMarkdown;
use ou_notifications::chat_ai::{
    ChatAiAnswer, ChatAiAnswerer, ChatAiCitation, ChatAiOutcome, ChatAiRequest,
};
use ou_notifications::chat_members::ChatWorkspace;
use ou_notifications::chat_project::{
    get_chosen_project, remember_chosen_project, resolve_home_member,
};
use ou_notifications::microsoft_teams_reaction_notes::MicrosoftTeamsReactionNotes;
use ou_notifications::operator_slack::{
    OperatorSlackWebhooks, ProjectCreatedNotice, ProjectDeletedNotice, UserCreatedNotice,
};
use ou_notifications::playbook_approval::{
    encode_value, target_field, ApprovalPress, ApprovalRound, ApprovalWords, ApproveSomeForm,
    FormTarget, PlaybookApprovalPresses, PressOutcome, APPROVE, REJECT, SLACK_TICKED_VALUE,
    SUBMIT_APPROVE_SOME, VIEW_APPROVE_SOME,
};
use ou_notifications::remediation_approval::{
    encode_slack_modal_metadata, RemediationApprovalDialog, RemediationApprovalPresses,
    RemediationPress, RemediationPressOutcome, DISMISS_REMEDIATION, SUBMIT_APPROVE_REMEDIATION,
    VIEW_APPROVE_REMEDIATION,
};
use ou_notifications::router::{NotificationRouterState, CHAT_AI_NOT_AVAILABLE};
use ou_notifications::slack::{SlackClient, SlackError};
use ou_notifications::slack_home::{refresh_after_connect, SlackHomeRefreshContext};
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsCardButton,
};
use ou_notifications::teams_message_markdown::{author, posted_at, read_time, to_markdown};
use ou_notifications::workspace_bot_posts::{BotPost, MessagePlace, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{router, send, serve, until, FakeProvider, Reply, TestResult};
use crate::teams_client::app_of;

const SLACK_SECRET: &str = "batch3-slack-signing-secret";
const SLACK_TEAM: &str = "T0BATCH3";
const SLACK_ORG: &str = "E0BATCH3ORG";
const TEAMS_TENANT: &str = "tenant-batch3";
const BOT_APP_ID: &str = "00000000-0000-0000-0000-000000b3b075";
const SIGNING_KEY: &str = "batch3-token-signing-key-32bytes!";

const SLACK_RESPONDER: &str = "U0B3RESP";
const SLACK_VIEWER: &str = "U0B3VIEW";
const SLACK_STRANGER: &str = "U0B3STRG";
const TEAMS_RESPONDER: &str = "aad-b3-resp";
const TEAMS_VIEWER: &str = "aad-b3-view";
const TEAMS_STRANGER: &str = "aad-b3-strg";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "batch3-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

fn localhost_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

fn slack_signature(timestamp: i64, body: &str) -> Result<String, hmac::digest::InvalidLength> {
    let mut mac = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes())?;
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    Ok(format!("v0={}", hex::encode(mac.finalize().into_bytes())))
}

async fn slack_post(
    app: &Router,
    path: &str,
    body: &str,
    content_type: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let ts = Utc::now().timestamp();
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", content_type)
        .header("x-slack-request-timestamp", ts.to_string())
        .header("x-slack-signature", slack_signature(ts, body)?)
        .body(Body::from(body.to_owned()))?;
    send(app, req).await
}

fn encode_form_payload(payload: &Value) -> String {
    format!(
        "payload={}",
        url::form_urlencoded::byte_serialize(payload.to_string().as_bytes()).collect::<String>()
    )
}

async fn insert_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_user(pool: &PgPool, name: &str, email: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_team_with_member(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    permission: &str,
    user_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission"
           ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES ($1, 1, $2, $3, $4, false, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(permission)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember"
           ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, true, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(team_id)
}

async fn insert_project_auth(
    pool: &PgPool,
    project_id: Uuid,
    workspace_type: &str,
    workspace_project_id: &str,
    auth_token: &str,
    misc_data: Value,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(workspace_type)
    .bind(workspace_project_id)
    .bind(auth_token)
    .bind(misc_data)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_user_auth(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    workspace_type: &str,
    workspace_user_id: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
           ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, 'user-tok', '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(user_id)
    .bind(workspace_type)
    .bind(workspace_user_id)
    .execute(pool)
    .await?;
    Ok(id)
}

#[derive(Debug, Default)]
struct MockAiState {
    pre_check: Option<String>,
    outcome: Option<ChatAiOutcome>,
    seen_requests: Vec<ChatAiRequest>,
}

#[derive(Debug, Clone)]
struct MockChatAi {
    state: Arc<Mutex<MockAiState>>,
}

impl MockChatAi {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(MockAiState::default())),
        }
    }

    fn set_pre_check(&self, refusal: Option<&str>) {
        self.state.lock().pre_check = refusal.map(str::to_owned);
    }

    fn set_outcome(&self, outcome: ChatAiOutcome) {
        self.state.lock().outcome = Some(outcome);
    }

    fn requests(&self) -> Vec<ChatAiRequest> {
        self.state.lock().seen_requests.clone()
    }
}

#[async_trait]
impl ChatAiAnswerer for MockChatAi {
    async fn check_before_answering(&self, _project_id: Uuid) -> Option<String> {
        self.state.lock().pre_check.clone()
    }

    async fn answer_question(&self, request: ChatAiRequest) -> ChatAiOutcome {
        let mut guard = self.state.lock();
        guard.seen_requests.push(request);
        guard.outcome.clone().unwrap_or(ChatAiOutcome::Failed)
    }
}

#[derive(Debug, Clone)]
struct MockPlaybookApprovals {
    mode: Arc<Mutex<String>>,
}

impl MockPlaybookApprovals {
    fn new(mode: &str) -> Self {
        Self {
            mode: Arc::new(Mutex::new(mode.to_owned())),
        }
    }

    fn set_mode(&self, mode: &str) {
        *self.mode.lock() = mode.to_owned();
    }
}

#[async_trait]
impl PlaybookApprovalPresses for MockPlaybookApprovals {
    async fn press(&self, press: ApprovalPress<'_>) -> PressOutcome {
        let mode = self.mode.lock().clone();
        match (press.action_id, mode.as_str()) {
            (VIEW_APPROVE_SOME, "form") => PressOutcome::ShowForm(ApproveSomeForm {
                round: press.round.clone(),
                words: ApprovalWords::in_english(),
                action: FeedMarkdown::as_markdown("Block **2 addresses**"),
                targets: vec![
                    FormTarget {
                        label: "IP 1.2.3.4".to_owned(),
                        value: "1.2.3.4".to_owned(),
                    },
                    FormTarget {
                        label: "IP 5.6.7.8".to_owned(),
                        value: "5.6.7.8".to_owned(),
                    },
                ],
            }),
            (SUBMIT_APPROVE_SOME, _) if press.ticked.is_empty() => {
                PressOutcome::Refused("Keep at least one ticked to approve the step.".to_owned())
            }
            (SUBMIT_APPROVE_SOME, "refuse") => PressOutcome::Refused(
                "This approval changed after the message was sent.".to_owned(),
            ),
            (APPROVE | SUBMIT_APPROVE_SOME, _) => PressOutcome::Decided(format!(
                "Approved {} target(s) in {}.",
                press.ticked.len(),
                press.pressed_in.display_name()
            )),
            (REJECT, _) => PressOutcome::Decided("Rejected step.".to_owned()),
            _ => PressOutcome::Refused("Unsupported action.".to_owned()),
        }
    }
}

#[derive(Clone)]
struct MockRemediationApprovals {
    incident_id: Uuid,
    mode: Arc<Mutex<String>>,
}

impl MockRemediationApprovals {
    fn new(incident_id: Uuid) -> Self {
        Self {
            incident_id,
            mode: Arc::new(Mutex::new("ok".to_owned())),
        }
    }
}

#[async_trait]
impl RemediationApprovalPresses for MockRemediationApprovals {
    async fn press(&self, press: RemediationPress<'_>) -> RemediationPressOutcome {
        let mode = self.mode.lock().clone();
        match (press.action_id, mode.as_str()) {
            (VIEW_APPROVE_REMEDIATION, "ok") => {
                RemediationPressOutcome::Dialog(RemediationApprovalDialog {
                    title: "Approve this fix?".to_owned(),
                    markdown: FeedMarkdown::as_markdown("Restart **checkout-api** deployment."),
                    teams_parts: vec!["Restart checkout-api deployment.".to_owned()],
                    submit_title: "Approve and run".to_owned(),
                    cancel_title: "Cancel".to_owned(),
                    value: press.value.to_owned(),
                })
            }
            (DISMISS_REMEDIATION, _) => RemediationPressOutcome::Answer {
                markdown: "Dismissed proposed fix.".to_owned(),
                text: "Dismissed proposed fix.".to_owned(),
                log_button_action: Some("dismiss_remediation"),
                incident_id: Some(self.incident_id),
                alert_id: None,
            },
            (SUBMIT_APPROVE_REMEDIATION, _) => RemediationPressOutcome::Answer {
                markdown: "Approved and started fix.".to_owned(),
                text: "Approved and started fix.".to_owned(),
                log_button_action: Some("approve_remediation"),
                incident_id: Some(self.incident_id),
                alert_id: None,
            },
            _ => RemediationPressOutcome::Answer {
                markdown: "Cannot open dialog right now.".to_owned(),
                text: "Cannot open dialog right now.".to_owned(),
                log_button_action: None,
                incident_id: None,
                alert_id: None,
            },
        }
    }
}

struct BotKeys {
    key_pair: RsaKeyPair,
    openid: FakeProvider,
    _jwks: FakeProvider,
}

async fn make_bot_keys() -> Result<BotKeys, Box<dyn std::error::Error>> {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let jwks = json!({
        "keys": [{
            "kid": "b3-key-1",
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"]
        }]
    });
    let jwks = FakeProvider::start(StatusCode::OK, &jwks.to_string()).await?;
    let metadata = json!({ "jwks_uri": format!("{}/keys", jwks.base_url) });
    let openid = FakeProvider::start(StatusCode::OK, &metadata.to_string()).await?;
    Ok(BotKeys {
        key_pair,
        openid,
        _jwks: jwks,
    })
}

fn sign_bot_jwt(
    key_pair: &RsaKeyPair,
    service_url: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "b3-key-1", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": BOT_APP_ID,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": service_url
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

#[derive(Debug, Clone)]
struct RecordedCall {
    method: String,
    path: String,
    body_text: String,
}

async fn spawn_slack_mock() -> Result<(String, Arc<Mutex<Vec<RecordedCall>>>), std::io::Error> {
    let calls: Arc<Mutex<Vec<RecordedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .fallback(
            |State(calls): State<Arc<Mutex<Vec<RecordedCall>>>>, req: Request<Body>| async move {
                let (parts, incoming) = req.into_parts();
                let body_bytes = incoming
                    .collect()
                    .await
                    .map(|c| c.to_bytes().to_vec())
                    .unwrap_or_default();
                let body_text = String::from_utf8_lossy(&body_bytes).into_owned();
                let path = parts.uri.path().to_owned();
                calls.lock().push(RecordedCall {
                    method: parts.method.to_string(),
                    path: path.clone(),
                    body_text: body_text.clone(),
                });
                let resp = match path.as_str() {
                    "/conversations.history" => json!({
                        "ok": true,
                        "messages": [
                            { "ts": "1700000001.000100", "user": SLACK_RESPONDER, "text": "Root cause is bad deploy" },
                            { "ts": "1700000002.000100", "bot_id": "B0BOT", "text": "Previous assistant answer" }
                        ]
                    }),
                    "/conversations.replies" => json!({
                        "ok": true,
                        "messages": [
                            { "ts": "1700000001.000100", "user": SLACK_RESPONDER, "text": "Why is checkout failing?" },
                            { "ts": "1700000002.000100", "bot_id": "B0BOT", "text": "Error rate spiked 5m ago." }
                        ]
                    }),
                    "/chat.postMessage" => json!({
                        "ok": true,
                        "channel": "C0INCIDENT",
                        "ts": "1700000099.000100"
                    }),
                    "/views.publish" | "/views.open" | "/chat.postEphemeral" | "/chat.delete"
                    | "/chat.update" | "/response-hook" => json!({ "ok": true }),
                    "/auth.teams.list" => json!({
                        "ok": true,
                        "teams": [{ "id": SLACK_TEAM, "name": "Core Workspace" }]
                    }),
                    _ => json!({ "ok": true }),
                };
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    resp.to_string(),
                )
                    .into_response()
            },
        )
        .with_state(Arc::clone(&calls));
    Ok((serve(app).await?, calls))
}

#[tokio::test]
async fn slack_home_commands_options_events_and_actions_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);

    // Two projects connected to the same Slack team so multi-project Home switching is exercised.
    let project_a = insert_project(&pool, "Alpha Payments").await?;
    let project_b = insert_project(&pool, "Beta Billing").await?;
    let responder = insert_user(&pool, "Rita Responder", "rita@example.test").await?;
    let viewer = insert_user(&pool, "Vic Viewer", "vic@example.test").await?;

    let _team_a =
        insert_team_with_member(&pool, project_a, "Core SRE", "ProjectOwner", responder).await?;
    let _team_v = insert_team_with_member(&pool, project_a, "Readers", "Viewer", viewer).await?;
    let _team_b =
        insert_team_with_member(&pool, project_b, "Beta SRE", "ProjectOwner", responder).await?;

    insert_project_auth(
        &pool,
        project_b,
        "Slack",
        SLACK_TEAM,
        "xoxb-beta",
        json!({ "botUserId": "UBOT01", "teamName": "Acme" }),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "createdAt" = NOW() - INTERVAL '5 minutes', "updatedAt" = NOW() - INTERVAL '5 minutes'
           WHERE "projectId" = $1"#,
    )
    .bind(project_b)
    .execute(&pool)
    .await?;
    insert_project_auth(
        &pool,
        project_a,
        "Slack",
        SLACK_TEAM,
        "xoxb-alpha",
        json!({ "botUserId": "UBOT01", "teamName": "Acme" }),
    )
    .await?;
    insert_user_auth(&pool, project_b, responder, "Slack", SLACK_RESPONDER).await?;
    sqlx::query(
        r#"UPDATE "WorkspaceUserAuthToken"
           SET "createdAt" = NOW() - INTERVAL '5 minutes', "updatedAt" = NOW() - INTERVAL '5 minutes'
           WHERE "projectId" = $1"#,
    )
    .bind(project_b)
    .execute(&pool)
    .await?;
    insert_user_auth(&pool, project_a, responder, "Slack", SLACK_RESPONDER).await?;
    insert_user_auth(&pool, project_a, viewer, "Slack", SLACK_VIEWER).await?;

    // Seed Incident, Alert, ScheduledMaintenance, Monitor, OnCallDutyPolicy & active TimeLog.
    let inc_state_created = Uuid::new_v4();
    let inc_state_ack = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    for (sid, name, order, is_c, is_a, is_r) in [
        (
            inc_state_created,
            "Investigating",
            1_i16,
            true,
            false,
            false,
        ),
        (inc_state_ack, "Acknowledged", 2_i16, false, true, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState"
               ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, '#f00', $5, $6, $7, $8, NOW(), NOW(), 1)"#,
        )
        .bind(sid).bind(project_a).bind(name).bind(format!("is-{}", sid.simple()))
        .bind(order).bind(is_c).bind(is_a).bind(is_r)
        .execute(&pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', $3, '#f00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev).bind(project_a).bind(format!("sev-{}", inc_sev.simple()))
    .execute(&pool).await?;

    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId", "postUpdatesToWorkspaceChannels", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout outage', $3, 42, 'INC-42', $4, $5, $6, NOW(), NOW(), 1)"#,
    )
    .bind(incident_id).bind(project_a).bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state_created).bind(inc_sev)
    .bind(json!([{ "id": "C0INCIDENT", "name": "inc-42", "workspaceType": "Slack" }]))
    .execute(&pool).await?;

    let alert_state_c = Uuid::new_v4();
    let alert_state_a = Uuid::new_v4();
    let alert_state_r = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    for (sid, name, order, is_c, is_a, is_r) in [
        (alert_state_c, "Triggered", 1_i16, true, false, false),
        (alert_state_a, "Acknowledged", 2_i16, false, true, false),
        (alert_state_r, "Resolved", 3_i16, false, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState"
               ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, '#fa0', $4, $5, $6, $7, NOW(), NOW(), 1)"#,
        )
        .bind(sid).bind(project_a).bind(name).bind(order).bind(is_c).bind(is_a).bind(is_r)
        .execute(&pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'High', $3, '#fa0', 1, NOW(), NOW(), 1)"#,
    )
    .bind(alert_sev).bind(project_a).bind(format!("asev-{}", alert_sev.simple()))
    .execute(&pool).await?;
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert"
           ("_id", "projectId", "title", "alertNumber", "alertNumberWithPrefix", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'High CPU on web-1', 7, 'ALT-7', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(alert_id).bind(project_a).bind(alert_state_c).bind(alert_sev)
    .execute(&pool).await?;

    let maint_sched = Uuid::new_v4();
    for (sid, name, order) in [
        (maint_sched, "Scheduled", 1_i16),
        (Uuid::new_v4(), "Ongoing", 2_i16),
        (Uuid::new_v4(), "Ended", 3_i16),
        (Uuid::new_v4(), "Completed", 4_i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState"
               ("_id", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3::text, $4, '#08f', $5, $3::text = 'Scheduled', $3::text = 'Ongoing', $3::text = 'Ended', $3::text = 'Completed', NOW(), NOW(), 1)"#,
        )
        .bind(sid).bind(project_a).bind(name).bind(format!("ms-{}", sid.simple()))
        .bind(order)
        .execute(&pool).await?;
    }
    let maint_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance"
           ("_id", "projectId", "title", "slug", "scheduledMaintenanceNumber", "scheduledMaintenanceNumberWithPrefix", "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'DB Upgrade', $3, 3, 'SM-3', $4, NOW() + INTERVAL '1 hour', NOW() + INTERVAL '2 hours', NOW(), NOW(), 1)"#,
    )
    .bind(maint_id).bind(project_a).bind(format!("sm-{}", maint_id.simple())).bind(maint_sched)
    .execute(&pool).await?;

    let monitor_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Operational', $3, '#0f0', true, 1, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_status_id).bind(project_a).bind(format!("ms-{}", monitor_status_id.simple()))
    .execute(&pool).await?;
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout API', $3, 'Website', $4, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_id).bind(project_a).bind(format!("mon-{}", monitor_id.simple())).bind(monitor_status_id)
    .execute(&pool).await?;

    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary SRE', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id).bind(project_a).bind(format!("pol-{}", policy_id.simple()))
    .execute(&pool).await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyTimeLog"
           ("_id", "projectId", "onCallDutyPolicyId", "userId", "startsAt", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW() - INTERVAL '10 minutes', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4()).bind(project_a).bind(policy_id).bind(responder)
    .execute(&pool).await?;

    // 1) Directly exercise `slack_home` functions against live PG + mock Slack.
    let (slack_url, slack_calls) = spawn_slack_mock().await?;
    let slack_client = SlackClient::new(slack_url.clone(), false);
    let candidate_projects = [project_a, project_b];
    assert_eq!(
        get_chosen_project(&pool, "Slack", SLACK_RESPONDER, &candidate_projects).await,
        None
    );
    remember_chosen_project(&pool, "Slack", SLACK_RESPONDER, project_a).await;
    assert_eq!(
        get_chosen_project(&pool, "Slack", SLACK_RESPONDER, &candidate_projects).await,
        Some(project_a)
    );
    let home = resolve_home_member(
        &pool,
        None,
        ChatWorkspace::Slack(SLACK_TEAM),
        SLACK_RESPONDER,
        None,
    )
    .await
    .map_err(|e| format!("resolve_home_member failed: {e:?}"))?;
    assert_eq!(home.member.project_id, project_a);
    assert!(home.is_in_several_projects);
    assert_eq!(home.choices.len(), 2);

    // Explicit switch to Beta and refresh_after_connect.
    let home_b = resolve_home_member(
        &pool,
        None,
        ChatWorkspace::Slack(SLACK_TEAM),
        SLACK_RESPONDER,
        Some(project_b),
    )
    .await
    .map_err(|e| format!("resolve_home_member beta failed: {e:?}"))?;
    assert_eq!(home_b.member.project_id, project_b);

    let refresh_ctx = SlackHomeRefreshContext {
        pool: pool.clone(),
        service: Arc::clone(&service),
        auth_resolver: None,
        slack: slack_client,
        product_name: "OneUptime".to_owned(),
        dashboard_url: Some("https://oneuptime.example.com/dashboard".to_owned()),
    };
    assert!(format!("{refresh_ctx:?}").contains("SlackHomeRefreshContext"));
    let homes = || -> Vec<String> {
        let calls = slack_calls.lock();
        let drawn = calls.iter().filter(|call| call.path == "/views.publish");
        drawn.map(|call| call.body_text.clone()).collect()
    };
    for (project, shown) in [
        (
            project_b,
            ["happening in *Beta Billing*", "No open incidents."],
        ),
        (
            project_a,
            ["happening in *Alpha Payments*", "Checkout outage"],
        ),
        (project_a, ["Switch project", "High CPU on web-1"]),
    ] {
        refresh_after_connect(&refresh_ctx, project, SLACK_RESPONDER).await;
        let homes = homes();
        let home = homes.last().ok_or("no Home was drawn")?;
        assert!(shown.iter().all(|shown| home.contains(shown)), "{home}");
    }

    // 2) Build full NotificationRouterState with mock AI, playbook, and remediation handlers.
    let mock_ai = MockChatAi::new();
    let mock_playbook = MockPlaybookApprovals::new("form");
    let mock_remediation = MockRemediationApprovals::new(incident_id);
    let make_app = |with_ai: bool| {
        let mut st = NotificationRouterState {
            slack_signing_secret: Some(SLACK_SECRET.to_owned()),
            slack_client: Some(Arc::new(SlackClient::new(slack_url.clone(), false))),
            token_signing_key: Some(SIGNING_KEY.to_owned()),
            playbook_approvals: Some(Arc::new(mock_playbook.clone())),
            remediation_approvals: Some(Arc::new(mock_remediation.clone())),
            chat_ai: with_ai.then(|| Arc::new(mock_ai.clone()) as Arc<dyn ChatAiAnswerer>),
            product_name: Some("OneUptime".to_owned()),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None);
        st.slack_bot_token = Some("xoxb-alpha".to_owned());
        router(st)
    };

    // --- Slack Events without chat_ai ---
    let app_no_ai = make_app(false);
    let r = slack_post(
        &app_no_ai,
        "/api/slack/events",
        &json!({ "type": "url_verification", "challenge": "chal-123" }).to_string(),
        "application/json",
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()?["challenge"], "chal-123");

    // app_home_opened (connected & unconnected)
    for (uid, shown) in [
        (SLACK_RESPONDER, "Checkout outage"),
        (SLACK_STRANGER, "Connect your Slack account"),
    ] {
        let before = homes().len();
        let r = slack_post(
            &app_no_ai,
            "/api/slack/events",
            &json!({
                "type": "event_callback",
                "team_id": SLACK_TEAM,
                "event": { "type": "app_home_opened", "user": uid }
            })
            .to_string(),
            "application/json",
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
        until(|| homes().len() > before).await;
        let homes = homes();
        let home = homes.get(before).ok_or("no Home was drawn")?;
        assert!(home.contains(uid) && home.contains(shown), "{home}");
    }

    // app_mention when chat_ai is None -> tells whoever asked CHAT_AI_NOT_AVAILABLE
    let r = slack_post(
        &app_no_ai,
        "/api/slack/events",
        &json!({
            "type": "event_callback",
            "team_id": SLACK_TEAM,
            "event": {
                "type": "app_mention",
                "user": SLACK_RESPONDER,
                "channel": "C0INCIDENT",
                "ts": "1700000010.000100",
                "text": "<@UBOT01> what is down?"
            }
        })
        .to_string(),
        "application/json",
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    answered(&slack_calls, "/chat.postEphemeral", CHAT_AI_NOT_AVAILABLE).await;

    // reaction_added (pushpin -> internal note, mega -> public note), each confirmed in the thread
    for (uid, emoji, ts) in [
        (SLACK_RESPONDER, "pushpin", "1700000001.000100"),
        (SLACK_RESPONDER, "mega", "1700000001.000100"),
        (SLACK_VIEWER, "pushpin", "1700000001.000100"),
        (SLACK_RESPONDER, "eyes", "1700000001.000100"),
    ] {
        let r = slack_post(
            &app_no_ai,
            "/api/slack/events",
            &json!({
                "type": "event_callback",
                "team_id": SLACK_TEAM,
                "event": {
                    "type": "reaction_added",
                    "user": uid,
                    "reaction": emoji,
                    "item": { "type": "message", "channel": "C0INCIDENT", "ts": ts }
                }
            })
            .to_string(),
            "application/json",
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }
    for saved in [
        "Saved as a *private note* on",
        "Saved as a *public note* on",
    ] {
        answered(&slack_calls, "/chat.postMessage", saved).await;
    }
    let internal_notes: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    let public_notes: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(internal_notes >= 1, "expected internal note from pushpin");
    assert!(public_notes >= 1, "expected public note from mega");

    // pin_added event
    let r = slack_post(
        &app_no_ai,
        "/api/slack/events",
        &json!({
            "type": "event_callback",
            "team_id": SLACK_TEAM,
            "event": {
                "type": "pin_added",
                "user": SLACK_RESPONDER,
                "channel_id": "C0INCIDENT",
                "item": { "type": "message", "message": { "ts": "1700000001.000100", "text": "Pinned root cause" } }
            }
        })
        .to_string(),
        "application/json",
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // team_access_granted & team_access_revoked (Enterprise Grid)
    for ev_type in ["team_access_granted", "team_access_revoked"] {
        let r = slack_post(
            &app_no_ai,
            "/api/slack/events",
            &json!({
                "type": "event_callback",
                "enterprise_id": SLACK_ORG,
                "event": { "type": ev_type, "team_ids": [SLACK_TEAM] }
            })
            .to_string(),
            "application/json",
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }

    // --- Slack Events WITH chat_ai (pre-check refusal, Answered w/ history, Refused, Failed) ---
    let app = make_app(true);
    let calls_before_pre = slack_calls.lock().len();
    mock_ai.set_pre_check(Some("AI credits exhausted."));
    let r = slack_post(
        &app,
        "/api/slack/events",
        &json!({
            "type": "event_callback",
            "team_id": SLACK_TEAM,
            "event": {
                "type": "message",
                "channel_type": "im",
                "user": SLACK_VIEWER,
                "channel": "D0DM001",
                "ts": "1700000020.000100",
                "text": "Are monitors healthy?"
            }
        })
        .to_string(),
        "application/json",
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    for _ in 0..40 {
        if slack_calls.lock()[calls_before_pre..]
            .iter()
            .any(|c| c.path == "/chat.postMessage" && c.body_text.contains("AI credits exhausted"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    mock_ai.set_pre_check(None);
    mock_ai.set_outcome(ChatAiOutcome::Answered(ChatAiAnswer {
        content_in_markdown: "Monitor **Checkout API** is currently down.".to_owned(),
        citations: vec![ChatAiCitation {
            label: "Monitors".to_owned(),
            row_count: 1,
        }],
        stop_note_in_markdown: Some("Reached step limit.".to_owned()),
    }));
    let r = slack_post(
        &app,
        "/api/slack/events",
        &json!({
            "type": "event_callback",
            "team_id": SLACK_TEAM,
            "event": {
                "type": "app_mention",
                "user": SLACK_RESPONDER,
                "channel": "C0INCIDENT",
                "ts": "1700000021.000100",
                "thread_ts": "1700000001.000100",
                "text": "<@UBOT01> summarize this thread"
            }
        })
        .to_string(),
        "application/json",
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    for _ in 0..40 {
        if !mock_ai.requests().is_empty()
            && slack_calls.lock().iter().any(|c| c.path == "/chat.delete")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    for (idx, outcome) in [
        ChatAiOutcome::Refused("Project AI is turned off.".to_owned()),
        ChatAiOutcome::Failed,
    ]
    .into_iter()
    .enumerate()
    {
        let expected_reqs = idx + 2;
        mock_ai.set_outcome(outcome);
        let r = slack_post(
            &app,
            "/api/slack/events",
            &json!({
                "type": "event_callback",
                "team_id": SLACK_TEAM,
                "event": {
                    "type": "message",
                    "channel_type": "im",
                    "user": SLACK_VIEWER,
                    "channel": "D0DM001",
                    "ts": format!("170000002{}.000100", idx + 2),
                    "text": "status check?"
                }
            })
            .to_string(),
            "application/json",
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
        for _ in 0..40 {
            if mock_ai.requests().len() >= expected_reqs {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert!(mock_ai.requests().len() >= 3);

    // --- Slack Actions: overflow, SwitchHomeProject, ShowOnCall, Notes, Playbook, Remediation, Moves ---
    let post_action = |payload: Value| {
        let app = app.clone();
        async move {
            slack_post(
                &app,
                "/api/slack/actions",
                &encode_form_payload(&payload),
                "application/x-www-form-urlencoded",
            )
            .await
        }
    };

    // SwitchHomeProject to Beta & back to Alpha, plus ShowOnCall and alert/maintenance moves
    let before = homes().len();
    let r = post_action(json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "response_url": format!("{slack_url}/response-hook"),
        "actions": [{ "action_id": "SwitchHomeProject", "value": project_b.to_string() }]
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    until(|| homes().len() > before).await;
    let switched = homes();
    let home = switched.get(before).ok_or("no Home was drawn")?;
    assert!(home.contains("happening in *Beta Billing*"), "{home}");
    assert_eq!(
        get_chosen_project(&pool, "Slack", SLACK_RESPONDER, &candidate_projects).await,
        Some(project_b)
    );
    remember_chosen_project(&pool, "Slack", SLACK_RESPONDER, project_a).await;

    let r = post_action(json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "response_url": format!("{slack_url}/response-hook"),
        "actions": [{ "action_id": "ShowOnCall", "value": project_a.to_string() }]
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    answered(&slack_calls, "/response-hook", "No on-call schedules yet.").await;

    // Overflow unpacks selected_option.value -> AcknowledgeAlert / MarkAsOngoing
    let r = post_action(json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "actions": [{
            "action_id": "oneuptime_overflow_actions",
            "selected_option": { "value": format!("AcknowledgeAlert:{}", alert_id) }
        }]
    }))
    .await?;
    // A press that worked is not answered: the card and the record's channel show it.
    assert_eq!(r.json()?, json!({ "ok": true }));

    for (aid, val) in [
        ("ResolveAlert", alert_id),
        ("MarkAsOngoing", maint_id),
        ("MarkAsComplete", maint_id),
    ] {
        let r = post_action(json!({
            "type": "block_actions",
            "team": { "id": SLACK_TEAM },
            "user": { "id": SLACK_RESPONDER },
            "actions": [{ "action_id": aid, "value": val.to_string() }]
        }))
        .await?;
        assert_eq!(r.json()?, json!({ "ok": true }), "{aid}");
    }
    for (record, column, id, moved) in [
        ("Alert", "alert", alert_id, ["Acknowledged", "Resolved"]),
        (
            "ScheduledMaintenance",
            "scheduledMaintenance",
            maint_id,
            ["Ongoing", "Completed"],
        ),
    ] {
        let states = format!(
            r#"SELECT s."name" FROM "{record}StateTimeline" t
               JOIN "{record}State" s ON s."_id" = t."{column}StateId"
               WHERE t."{column}Id" = $1 ORDER BY t."createdAt""#
        );
        let states: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(states))
            .bind(id)
            .fetch_all(&pool)
            .await?;
        assert_eq!(states, moved, "{record}");
    }

    // AddAlertNote opens the form behind the request, and what it sends is saved
    let r = post_action(json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "trigger_id": "trig-alert-note",
        "actions": [{ "action_id": "AddAlertNote", "value": alert_id.to_string() }]
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    answered(&slack_calls, "/views.open", "trig-alert-note").await;
    let r = post_action(json!({
        "type": "view_submission",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "view": {
            "callback_id": "SubmitAlertNote",
            "private_metadata": json!({
                "oneuptime": 1, "value": alert_id, "channelId": "C0OPS", "private": 1
            }).to_string(),
            "state": { "values": { "note": { "note": { "value": "Investigating CPU spike" } } } }
        }
    }))
    .await?;
    assert_eq!(r.json()?, json!({ "response_action": "clear" }));
    let told = "You added a private note to Alert ALT-7";
    answered(&slack_calls, "/chat.postEphemeral", told).await;

    // Playbook approval: ViewApproveSome (opens modal), Approve, Reject, SubmitApproveSome (0 ticked error + ticked ok + refused)
    let round = ApprovalRound {
        project_id: project_a,
        run_id: Uuid::new_v4(),
        security_case_id: Uuid::new_v4(),
        step_index: 1,
        step_id: "block-ips".to_owned(),
        targets_digest: "abcdefghijklmnopqrstuv".to_owned(),
    };
    let signed_pb = encode_value(&round, SIGNING_KEY);
    let r = post_action(json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "trigger_id": "trig-pb-form",
        "actions": [{ "action_id": VIEW_APPROVE_SOME, "value": signed_pb }]
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    for aid in [APPROVE, REJECT] {
        let r = post_action(json!({
            "type": "block_actions",
            "team": { "id": SLACK_TEAM },
            "user": { "id": SLACK_RESPONDER },
            "actions": [{ "action_id": aid, "value": signed_pb }]
        }))
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }

    // SubmitApproveSome with zero boxes ticked -> returns Slack modal errors payload
    let r = post_action(json!({
        "type": "view_submission",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "view": {
            "callback_id": SUBMIT_APPROVE_SOME,
            "private_metadata": signed_pb,
            "state": { "values": { target_field(0): { target_field(0): { "selected_options": [] } } } }
        }
    }))
    .await?;
    assert_eq!(r.json()?["response_action"], "errors");

    // SubmitApproveSome with box ticked -> clears modal
    let r = post_action(json!({
        "type": "view_submission",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "view": {
            "callback_id": SUBMIT_APPROVE_SOME,
            "private_metadata": signed_pb,
            "state": { "values": { target_field(0): { target_field(0): { "selected_options": [{ "value": SLACK_TICKED_VALUE }] } } } }
        }
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    mock_playbook.set_mode("refuse");
    let r = post_action(json!({
        "type": "view_submission",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "view": {
            "callback_id": SUBMIT_APPROVE_SOME,
            "private_metadata": signed_pb,
            "state": { "values": { target_field(0): { target_field(0): { "selected_options": [{ "value": SLACK_TICKED_VALUE }] } } } }
        }
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // Remediation approval: ViewApproveRemediation (modal), DismissRemediation, SubmitApproveRemediation
    let rem_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Pending', 'ApprovalRequired', 'Command', NOW(), NOW())"#,
    )
    .bind(rem_id)
    .bind(project_a)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let rem_val = format!("{rem_id}:fp123:0");
    let r = post_action(json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "trigger_id": "trig-rem",
        "channel": { "id": "C0INCIDENT" },
        "message": { "ts": "1700000001.000100" },
        "actions": [{ "action_id": VIEW_APPROVE_REMEDIATION, "value": rem_val }]
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    let r = post_action(json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "channel": { "id": "C0INCIDENT" },
        "actions": [{ "action_id": DISMISS_REMEDIATION, "value": rem_val }]
    }))
    .await?;
    assert!(r.json()?["message"]
        .as_str()
        .unwrap_or("")
        .contains("Dismissed"));

    let r = post_action(json!({
        "type": "view_submission",
        "team": { "id": SLACK_TEAM },
        "user": { "id": SLACK_RESPONDER },
        "view": {
            "callback_id": SUBMIT_APPROVE_REMEDIATION,
            "private_metadata": encode_slack_modal_metadata(&rem_val, Some("C0INCIDENT"), Some("1700000001.000100")),
            "state": { "values": {} }
        }
    }))
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    // Every press that did something is in Notification Logs, and none that was refused (#17478).
    let pressed: Vec<String> = sqlx::query_scalar(
        r#"SELECT "message" FROM "WorkspaceNotificationLog"
           WHERE "projectId" = $1 AND "actionType" = 'ButtonPressed' ORDER BY "createdAt""#,
    )
    .bind(project_a)
    .fetch_all(&pool)
    .await?;
    let expected = [
        "acknowledge_alert",
        "resolve_alert",
        "mark_scheduled_maintenance_as_ongoing",
        "mark_scheduled_maintenance_as_complete",
        "add_alert_note",
        "approve_security_playbook_step",
        "reject_security_playbook_step",
        "approve_security_playbook_step",
        "dismiss_remediation",
        "approve_remediation",
    ]
    .map(|button| format!("User pressed button: {button}"));
    assert_eq!(pressed, expected);

    // --- Slack Slash Commands (/api/slack/command) ---
    mock_ai.set_outcome(ChatAiOutcome::Answered(ChatAiAnswer {
        content_in_markdown: "Checkout is degraded.".to_owned(),
        citations: vec![],
        stop_note_in_markdown: None,
    }));
    for (uid, text, with_resp_url, expect_substr) in [
        (
            SLACK_RESPONDER,
            "help",
            false,
            "Here's what /oneuptime can do",
        ),
        (
            SLACK_RESPONDER,
            "incdent Checkout is down",
            false,
            "/oneuptime incdent is not a command. Did you mean /oneuptime incident Checkout is down?",
        ),
        (
            SLACK_RESPONDER,
            "ask what is failing?",
            false,
            "Checkout is degraded",
        ),
        (SLACK_RESPONDER, "ask what is failing?", true, "On it"),
        (
            SLACK_RESPONDER,
            "which monitors are down?",
            false,
            "Checkout is degraded",
        ),
        (
            SLACK_RESPONDER,
            "is checkout down?",
            false,
            "Checkout is degraded",
        ),
    ] {
        let mut form = format!(
            "team_id={SLACK_TEAM}&user_id={uid}&command=%2Foneuptime&channel_id=C0INCIDENT&text={}",
            url::form_urlencoded::byte_serialize(text.as_bytes()).collect::<String>()
        );
        if with_resp_url {
            form.push_str(&format!(
                "&response_url={}",
                url::form_urlencoded::byte_serialize(
                    format!("{slack_url}/response-hook").as_bytes()
                )
                .collect::<String>()
            ));
        }
        let r = slack_post(
            &app,
            "/api/slack/command",
            &form,
            "application/x-www-form-urlencoded",
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
        let body = r.json()?;
        let reply_text = body["text"].as_str().unwrap_or("");
        assert!(
            reply_text.contains(expect_substr),
            "command `{text}` for `{uid}` got: {reply_text}"
        );
    }

    // The other commands are answered behind the request, which Slack waits three seconds for.
    let answers_url = format!("{slack_url}/response-hook");
    for (uid, text, asked, told) in [
        (
            SLACK_RESPONDER,
            "incident INC-42",
            "/response-hook",
            "Investigating",
        ),
        (
            SLACK_RESPONDER,
            "maintenance",
            "/views.open",
            "New Maintenance Event",
        ),
        (
            SLACK_STRANGER,
            "incident",
            "/response-hook",
            "Connect your Slack account in Alpha Payments to declare an incident",
        ),
    ] {
        let form = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("team_id", SLACK_TEAM),
                ("user_id", uid),
                ("command", "/oneuptime"),
                ("channel_id", "C0INCIDENT"),
                ("text", text),
                ("trigger_id", "trig-command"),
                ("response_url", answers_url.as_str()),
            ])
            .finish();
        let form_type = "application/x-www-form-urlencoded";
        let r = slack_post(&app, "/api/slack/command", &form, form_type).await?;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.text(), "", "{text}");
        answered(&slack_calls, asked, told).await;
    }

    // --- Slack External Options Load (/api/slack/options-load) ---
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'checkout', $3, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_a)
    .bind(format!("service-{project_a}"))
    .execute(&pool)
    .await?;
    // The form they are asked for names its project.
    let form = json!({ "oneuptime": 1, "value": "", "projectId": project_a }).to_string();
    for (action_id, query, expected_opt) in [
        ("affectedResources", "check", "checkout (Service)"),
        ("another_field", "", r#"{"options":[]}"#),
    ] {
        let payload = json!({
            "type": "block_suggestion",
            "team": { "id": SLACK_TEAM },
            "user": { "id": SLACK_RESPONDER },
            "view": { "type": "modal", "private_metadata": form },
            "action_id": action_id,
            "value": query
        });
        let r = slack_post(
            &app,
            "/api/slack/options-load",
            &encode_form_payload(&payload),
            "application/x-www-form-urlencoded",
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
        let txt = r.text();
        assert!(
            txt.contains(expected_opt),
            "options-load {action_id} expected {expected_opt}, got {txt}"
        );
    }

    // Unconnected user gets empty options list
    let r = slack_post(
        &app,
        "/api/slack/options-load",
        &encode_form_payload(&json!({
            "type": "block_suggestion",
            "team": { "id": SLACK_TEAM },
            "user": { "id": SLACK_STRANGER },
            "action_id": "affectedResources",
            "value": ""
        })),
        "application/x-www-form-urlencoded",
    )
    .await?;
    assert_eq!(r.json()?["options"], json!([]));

    Ok(())
}

/// Waits for an answer: it is sent behind the request that asked for it. `asked` is the method or
/// the path of the request that carries it.
async fn answered(calls: &Mutex<Vec<RecordedCall>>, asked: &str, text: &str) {
    let is_answered = || {
        let calls = calls.lock();
        calls.iter().any(|call| {
            (call.method == asked || call.path == asked) && call.body_text.contains(text)
        })
    };
    until(is_answered).await;
    assert!(is_answered(), "not answered: {text}");
}

#[tokio::test]
async fn teams_bot_messages_ai_feedback_approvals_and_operator_slack_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);

    let project_id = insert_project(&pool, "Teams Ops").await?;
    let responder = insert_user(&pool, "Tina Teams", "tina@example.test").await?;
    let viewer = insert_user(&pool, "Vic Teams", "vic-teams@example.test").await?;
    insert_team_with_member(&pool, project_id, "Ops", "ProjectOwner", responder).await?;
    insert_team_with_member(&pool, project_id, "Viewers", "Viewer", viewer).await?;

    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState"
           ("_id", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Open', '#f00', 1, true, NOW(), NOW(), 1)"#,
    )
    .bind(alert_state).bind(project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev1', $3, '#f00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(alert_sev).bind(project_id).bind(format!("asev-{}", alert_sev.simple()))
    .execute(&pool).await?;
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert"
           ("_id", "projectId", "title", "alertNumber", "alertNumberWithPrefix", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Disk full', 9, 'ALT-9', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(alert_id).bind(project_id).bind(alert_state).bind(alert_sev)
    .execute(&pool).await?;

    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Created', $3, '#f00', 1, true, NOW(), NOW(), 1)"#,
    )
    .bind(inc_state).bind(project_id).bind(format!("is-{}", inc_state.simple()))
    .execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev1', $3, '#f00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev).bind(project_id).bind(format!("isev-{}", inc_sev.simple()))
    .execute(&pool).await?;
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'API latency', $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(incident_id).bind(project_id).bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state).bind(inc_sev)
    .execute(&pool).await?;

    insert_project_auth(
        &pool,
        project_id,
        "MicrosoftTeams",
        TEAMS_TENANT,
        "graph-tok",
        json!({ "botId": "28:bot-id" }),
    )
    .await?;
    insert_user_auth(
        &pool,
        project_id,
        responder,
        "MicrosoftTeams",
        TEAMS_RESPONDER,
    )
    .await?;
    insert_user_auth(&pool, project_id, viewer, "MicrosoftTeams", TEAMS_VIEWER).await?;

    // Mock Teams Graph + Bot Connector + OAuth token endpoint.
    let fail_put_update = Arc::new(Mutex::new(false));
    let teams_calls: Arc<Mutex<Vec<RecordedCall>>> = Arc::new(Mutex::new(Vec::new()));
    let teams_mock = Router::new()
        .fallback({
            let calls = Arc::clone(&teams_calls);
            let fail_put = Arc::clone(&fail_put_update);
            move |req: Request<Body>| {
                let calls = Arc::clone(&calls);
                let fail_put = Arc::clone(&fail_put);
                async move {
                    let (parts, incoming) = req.into_parts();
                    let body_bytes = incoming
                        .collect()
                        .await
                        .map(|c| c.to_bytes().to_vec())
                        .unwrap_or_default();
                    let body_text = String::from_utf8_lossy(&body_bytes).into_owned();
                    let path = parts.uri.path().to_owned();
                    let method = parts.method.to_string();
                    calls.lock().push(RecordedCall {
                        method: method.clone(),
                        path: path.clone(),
                        body_text,
                    });
                    if path.contains("/oauth2/v2.0/token") {
                        return (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({ "access_token": "mock-bot-token", "expires_in": 3600 }).to_string(),
                        )
                            .into_response();
                    }
                    if method == "PUT" && path.contains("/activities/") && *fail_put.lock() {
                        return (
                            StatusCode::BAD_REQUEST,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({ "error": { "code": "BadArgument", "message": "cannot update" } }).to_string(),
                        )
                            .into_response();
                    }
                    if path.starts_with("/v3/teams/") {
                        return (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1", "name": "Ops Team" }).to_string(),
                        )
                            .into_response();
                    }
                    if path.contains("/chats/") && path.ends_with("/messages") {
                        return (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({
                                "value": [{
                                    "id": "m-prev",
                                    "createdDateTime": "2026-01-01T00:00:00Z",
                                    "from": { "user": { "id": TEAMS_RESPONDER, "displayName": "Tina" } },
                                    "body": { "contentType": "text", "content": "Earlier DM question" }
                                }]
                            })
                            .to_string(),
                        )
                            .into_response();
                    }
                    if path.contains("/replies") {
                        return (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({
                                "value": [{
                                    "id": "m-reply-1",
                                    "createdDateTime": "2026-01-01T00:01:00Z",
                                    "from": { "application": { "id": BOT_APP_ID, "displayName": "OneUptime" } },
                                    "body": { "contentType": "text", "content": "Previous bot reply" }
                                }]
                            })
                            .to_string(),
                        )
                            .into_response();
                    }
                    if path.contains("/v1.0/teams/") && path.contains("/messages/") {
                        return (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            json!({
                                "id": "1700000000000",
                                "createdDateTime": "2026-01-01T00:00:00Z",
                                "from": { "user": { "id": TEAMS_RESPONDER, "displayName": "Tina" } },
                                "body": { "contentType": "text", "content": "Thread root question" }
                            })
                            .to_string(),
                        )
                            .into_response();
                    }
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "act-999" }).to_string(),
                    )
                        .into_response()
                }
            }
        });
    let teams_url = serve(teams_mock).await?;
    let operator_webhook = FakeProvider::start(StatusCode::OK, "ok").await?;

    let keys = make_bot_keys().await?;
    let verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        BOT_APP_ID,
        Some(format!("{}/openid", keys.openid.base_url)),
    );
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(teams_url.clone());
    teams_client.graph_origin_override = Some(teams_url.clone());
    teams_client.retry_base_delay = Duration::from_millis(1);
    teams_client.retry_max_delay = Duration::from_millis(2);

    let mock_ai = MockChatAi::new();
    let mock_pb = MockPlaybookApprovals::new("form");
    let mock_rem = MockRemediationApprovals::new(incident_id);
    let cache = Arc::new(LocalCacheBackend::new(1024));

    // 503 when bot_verifier is missing
    let app_no_verifier = router(NotificationRouterState::default());
    let req = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"type":"message"}"#))?;
    assert_eq!(
        send(&app_no_verifier, req).await?.status,
        StatusCode::SERVICE_UNAVAILABLE
    );

    let make_teams_app = |with_ai: bool| {
        router(
            NotificationRouterState {
                bot_verifier: Some(Arc::new(verifier.clone())),
                teams_client: Some(Arc::new(teams_client.clone())),
                teams_bot_token: Some("fallback-bot-tok".to_owned()),
                teams_app: TeamsAppCredentials {
                    client_id: Some(BOT_APP_ID.to_owned()),
                    client_secret: Some("bot-secret".to_owned()),
                    tenant_id: Some(TEAMS_TENANT.to_owned()),
                },
                token_signing_key: Some(SIGNING_KEY.to_owned()),
                playbook_approvals: Some(Arc::new(mock_pb.clone())),
                remediation_approvals: Some(Arc::new(mock_rem.clone())),
                chat_ai: with_ai.then(|| Arc::new(mock_ai.clone()) as Arc<dyn ChatAiAnswerer>),
                cache: Some(Arc::clone(&cache) as Arc<dyn ou_cache::CacheBackend>),
                slack_client: Some(Arc::new(SlackClient::new(
                    operator_webhook.base_url.clone(),
                    false,
                ))),
                notification_slack_webhook_on_ai_feedback: Some(format!(
                    "{}/ai-feedback",
                    operator_webhook.base_url
                )),
                product_name: Some("OneUptime".to_owned()),
                ..NotificationRouterState::default()
            }
            .with_pg_stores(pool.clone(), Arc::clone(&service), None),
        )
    };

    let app = make_teams_app(true);
    let jwt = sign_bot_jwt(&keys.key_pair, "https://smba.trafficmanager.net/teams/")?;
    let post_bot = |router_ref: &Router, activity: Value| {
        let router_ref = router_ref.clone();
        let jwt = jwt.clone();
        async move {
            let req = Request::builder()
                .method("POST")
                .uri("/api/microsoft-bot/messages")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {jwt}"))
                .body(Body::from(activity.to_string()))?;
            send(&router_ref, req).await
        }
    };

    // 401 on invalid token
    let bad_req = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .header("authorization", "Bearer not-a-jwt")
        .body(Body::from(r#"{"type":"message","channelId":"msteams"}"#))?;
    assert_eq!(send(&app, bad_req).await?.status, StatusCode::UNAUTHORIZED);

    // installationUpdate add (omits aadGroupId so Bot Connector fetch_team_details runs!) + remove
    let r = post_bot(&app, json!({
        "type": "installationUpdate",
        "action": "add",
        "channelId": "msteams",
        "serviceUrl": teams_url,
        "conversation": { "id": "19:team-thread@thread.tacv2", "tenantId": TEAMS_TENANT },
        "channelData": { "team": { "id": "19:team-thread@thread.tacv2" }, "tenant": { "id": TEAMS_TENANT } }
    })).await?;
    assert_eq!(r.status, StatusCode::OK);
    let installed_after_add: Value = sqlx::query_scalar(
        r#"SELECT "miscData"->'installedTeams' FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1 AND "workspaceType" = 'MicrosoftTeams'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        installed_after_add.get("graph-team-1").is_some(),
        "{installed_after_add}"
    );

    // conversationUpdate: teamRenamed, membersRemoved, membersAdded, teamDeleted
    for ev in [
        json!({
            "type": "conversationUpdate", "channelId": "msteams", "serviceUrl": teams_url,
            "conversation": { "id": "19:team-thread@thread.tacv2", "tenantId": TEAMS_TENANT },
            "channelData": { "eventType": "teamRenamed", "team": { "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1", "name": "Ops Renamed" } }
        }),
        json!({
            "type": "conversationUpdate", "channelId": "msteams", "serviceUrl": teams_url,
            "recipient": { "id": "28:bot-id" },
            "membersRemoved": [{ "id": "28:bot-id" }],
            "conversation": { "id": "19:team-thread@thread.tacv2", "tenantId": TEAMS_TENANT },
            "channelData": { "team": { "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1" } }
        }),
        json!({
            "type": "conversationUpdate", "channelId": "msteams", "serviceUrl": teams_url,
            "recipient": { "id": "28:bot-id" },
            "membersAdded": [{ "id": "28:bot-id" }],
            "conversation": { "id": "19:team-thread@thread.tacv2", "tenantId": TEAMS_TENANT },
            "channelData": { "team": { "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1", "name": "Ops Readded" } }
        }),
        json!({
            "type": "installationUpdate", "action": "remove", "channelId": "msteams", "serviceUrl": teams_url,
            "conversation": { "id": "19:team-thread@thread.tacv2", "tenantId": TEAMS_TENANT },
            "channelData": { "team": { "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1" } }
        }),
    ] {
        assert_eq!(post_bot(&app, ev).await?.status, StatusCode::OK);
    }

    // Invoke presses: Alert note open & submit (empty + valid), playbook ApproveSome form & submit, remediation View + Dismiss + Submit (Action.Submit w/ delete_activity)
    let round = ApprovalRound {
        project_id,
        run_id: Uuid::new_v4(),
        security_case_id: Uuid::new_v4(),
        step_index: 0,
        step_id: "s1".to_owned(),
        targets_digest: "abcdefghijklmnopqrstuv".to_owned(),
    };
    let signed_pb = encode_value(&round, SIGNING_KEY);
    let rem_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Pending', 'ApprovalRequired', 'Command', NOW(), NOW())"#,
    )
    .bind(rem_id)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let rem_val = format!("{rem_id}:fp456:0");

    for val in [
        json!({ "action": { "data": { "actionId": "AddAlertNote", "actionValue": alert_id.to_string() } } }),
        json!({ "action": { "data": { "actionId": "SubmitAlertNote", "actionValue": alert_id.to_string(), "note": "   " } } }),
        json!({ "action": { "data": { "action": "SubmitAlertNote", "actionValue": alert_id.to_string(), "note": "Disk cleaned" } } }),
        json!({ "action": { "data": { "actionId": VIEW_APPROVE_SOME, "actionValue": signed_pb } } }),
        json!({ "action": { "data": { "actionId": SUBMIT_APPROVE_SOME, "actionValue": signed_pb, target_field(0): "true" } } }),
        json!({ "action": { "data": { "actionId": VIEW_APPROVE_REMEDIATION, "actionValue": rem_val } } }),
        json!({ "action": { "data": { "actionId": DISMISS_REMEDIATION, "actionValue": rem_val } } }),
    ] {
        let r = post_bot(
            &app,
            json!({
                "type": "invoke", "channelId": "msteams", "serviceUrl": teams_url,
                "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
                "conversation": { "id": "19:ch@thread.tacv2", "tenantId": TEAMS_TENANT },
                "value": val
            }),
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }

    // What a card about a record asks for is answered in the conversation.
    for told in [
        "Add Private Note",
        "Type a note, then press Submit again.",
        "You added a private note to",
    ] {
        answered(&teams_calls, "POST", told).await;
    }

    // Action.Submit remediation approval deletes the original approval card best-effort
    let r = post_bot(&app, json!({
        "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
        "replyToId": "orig-card-id",
        "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
        "conversation": { "id": "19:ch@thread.tacv2", "conversationType": "channel", "tenantId": TEAMS_TENANT },
        "channelData": { "team": { "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1" } },
        "value": { "actionId": SUBMIT_APPROVE_REMEDIATION, "actionValue": rem_val }
    })).await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(teams_calls
        .lock()
        .iter()
        .any(|c| c.method == "DELETE" && c.path.contains("orig-card-id")));

    // Teams messages: help, stranger refusal, chat_ai = None, pre_check refusal, channel Answered (update ok + update failure fallback), personal DM Answered/Refused/Failed, messageReaction
    assert_eq!(
        post_bot(&app, json!({
            "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
            "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
            "conversation": { "id": "19:personal-chat", "conversationType": "personal", "tenantId": TEAMS_TENANT },
            "text": "<at>OneUptime</at> help"
        })).await?.status,
        StatusCode::OK
    );
    assert_eq!(
        post_bot(&app, json!({
            "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
            "from": { "id": "29:str", "aadObjectId": TEAMS_STRANGER },
            "conversation": { "id": "19:personal-chat", "conversationType": "personal", "tenantId": TEAMS_TENANT },
            "text": "ask why is api slow?"
        })).await?.status,
        StatusCode::OK
    );
    answered(&teams_calls, "POST", "to ask OneUptime AI").await;
    let app_no_ai = make_teams_app(false);
    assert_eq!(
        post_bot(&app_no_ai, json!({
            "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
            "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
            "conversation": { "id": "19:personal-chat", "conversationType": "personal", "tenantId": TEAMS_TENANT },
            "text": "status?"
        })).await?.status,
        StatusCode::OK
    );
    answered(&teams_calls, "POST", "does not answer questions in chat").await;

    mock_ai.set_pre_check(Some("Daily AI limit reached."));
    assert_eq!(
        post_bot(&app, json!({
            "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
            "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
            "conversation": { "id": "19:personal-chat", "conversationType": "personal", "tenantId": TEAMS_TENANT },
            "text": "which alerts are open?"
        })).await?.status,
        StatusCode::OK
    );
    answered(&teams_calls, "POST", "Daily AI limit reached.").await;

    mock_ai.set_pre_check(None);
    mock_ai.set_outcome(ChatAiOutcome::Answered(ChatAiAnswer {
        content_in_markdown: "One alert open: **Disk full**.".to_owned(),
        citations: vec![ChatAiCitation {
            label: "Alerts".to_owned(),
            row_count: 1,
        }],
        stop_note_in_markdown: None,
    }));
    // Channel mention -> placeholder + Graph thread history + PUT update + cache project ID
    assert_eq!(
        post_bot(
            &app,
            json!({
                "id": "cur-msg-1",
                "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
                "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
                "recipient": { "id": BOT_APP_ID, "name": "OneUptime" },
                "conversation": {
                    "id": "19:ch@thread.tacv2;messageid=1700000000000",
                    "conversationType": "channel",
                    "tenantId": TEAMS_TENANT
                },
                "channelData": {
                    "team": { "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1" },
                    "channel": { "id": "19:ch@thread.tacv2" }
                },
                "entities": [{ "type": "mention", "mentioned": { "id": BOT_APP_ID, "name": "OneUptime" }, "text": "<at>OneUptime</at>" }],
                "text": "<at>OneUptime</at> ask what happened?"
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    answered(&teams_calls, "PUT", "One alert open").await;

    // Channel mention when PUT fails -> falls back to send_activity
    *fail_put_update.lock() = true;
    assert_eq!(
        post_bot(
            &app,
            json!({
                "id": "cur-msg-2",
                "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
                "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
                "recipient": { "id": BOT_APP_ID, "name": "OneUptime" },
                "conversation": {
                    "id": "19:ch@thread.tacv2;messageid=1700000000000",
                    "conversationType": "channel",
                    "tenantId": TEAMS_TENANT
                },
                "channelData": {
                    "team": { "id": "19:team-thread@thread.tacv2", "aadGroupId": "graph-team-1" },
                    "channel": { "id": "19:ch@thread.tacv2" }
                },
                "entities": [{ "type": "mention", "mentioned": { "id": BOT_APP_ID, "name": "OneUptime" }, "text": "<at>OneUptime</at>" }],
                "text": "<at>OneUptime</at> check again"
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    answered(&teams_calls, "POST", "One alert open").await;
    *fail_put_update.lock() = false;

    // Personal DM with Answered, Refused, Failed (captures personalConversationId too!)
    for (id, outcome, said) in [
        (
            "dm-msg-1",
            ChatAiOutcome::Answered(ChatAiAnswer {
                content_in_markdown: "All good.".to_owned(),
                citations: vec![],
                stop_note_in_markdown: None,
            }),
            "All good.",
        ),
        (
            "dm-msg-2",
            ChatAiOutcome::Refused("AI disabled.".to_owned()),
            "AI disabled.",
        ),
        (
            "dm-msg-3",
            ChatAiOutcome::Failed,
            "I ran into a problem answering that question",
        ),
    ] {
        mock_ai.set_outcome(outcome);
        assert_eq!(
            post_bot(&app, json!({
                "id": id,
                "type": "message", "channelId": "msteams", "serviceUrl": teams_url,
                "from": { "id": "29:u1", "aadObjectId": TEAMS_RESPONDER },
                "conversation": { "id": "19:personal-chat", "conversationType": "personal", "tenantId": TEAMS_TENANT },
                "text": "check dm"
            })).await?.status,
            StatusCode::OK
        );
        answered(&teams_calls, "POST", said).await;
    }

    // messageReaction acknowledged
    assert_eq!(
        post_bot(
            &app,
            json!({
                "type": "messageReaction", "channelId": "msteams", "serviceUrl": teams_url,
                "conversation": { "id": "19:ch@thread.tacv2", "tenantId": TEAMS_TENANT }
            })
        )
        .await?
        .status,
        StatusCode::OK
    );

    // Teams AI feedback invoke -> resolves project from cache AND posts to operator Slack webhook!
    assert_eq!(
        post_bot(
            &app,
            json!({
                "type": "invoke",
                "name": "message/submitAction",
                "channelId": "msteams",
                "replyToId": "act-999",
                "from": { "name": "Tina Teams" },
                "conversation": {
                    "id": "19:ch@thread.tacv2;messageid=1700000000000",
                    "conversationType": "channel",
                    "tenantId": TEAMS_TENANT
                },
                "value": {
                    "actionName": "feedback",
                    "actionValue": {
                        "reaction": "like",
                        "feedback": "{\"feedbackText\":\"Super helpful!\"}"
                    }
                }
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert!(
        operator_webhook
            .requests()
            .iter()
            .any(|c| String::from_utf8_lossy(&c.body).contains("Super helpful!")),
        "expected operator AI feedback post"
    );

    // OperatorSlackWebhooks: from_lookup, Debug, notify_user_created, notify_project_created, notify_project_deleted
    let mut env_map: HashMap<&str, &str> = HashMap::new();
    let created_user_url = format!("{}/user-created", operator_webhook.base_url);
    let created_proj_url = format!("{}/proj-created", operator_webhook.base_url);
    let deleted_proj_url = format!("{}/proj-deleted", operator_webhook.base_url);
    env_map.insert(
        "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER",
        &created_user_url,
    );
    env_map.insert(
        "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_PROJECT",
        &created_proj_url,
    );
    env_map.insert(
        "NOTIFICATION_SLACK_WEBHOOK_ON_DELETED_PROJECT",
        &deleted_proj_url,
    );
    let mut hooks = OperatorSlackWebhooks::from_lookup(|k| env_map.get(k).map(|v| (*v).to_owned()));
    hooks.slack_client = Some(SlackClient::new(operator_webhook.base_url.clone(), false));
    assert!(format!("{hooks:?}").contains("has_on_created_user: true"));

    let mut click_ids = serde_json::Map::new();
    click_ids.insert("gclid".to_owned(), json!("GCLID-123"));
    hooks.notify_user_created(
        &UserCreatedNotice {
            name: Some("Alice <!channel>".to_owned()),
            email: Some("alice@acme.test".to_owned()),
            company_name: Some("Acme Inc".to_owned()),
            company_phone_number: Some("+15551234567".to_owned()),
            utm_source: Some("google".to_owned()),
            utm_medium: Some("cpc".to_owned()),
            utm_campaign: Some("launch".to_owned()),
            gad_source: Some("1".to_owned()),
            gad_campaign_id: Some("camp-9".to_owned()),
            click_ids: Some(click_ids),
        },
        Some("u-1"),
    );
    hooks.notify_project_created(&ProjectCreatedNotice {
        project_name: Some("Acme Prod".to_owned()),
        project_id: Some(project_id.to_string()),
        plan_name: Some("Growth".to_owned()),
        subscription_status: Some("active".to_owned()),
        created_owner_name: Some("Alice".to_owned()),
        created_owner_email: Some("alice@acme.test".to_owned()),
        is_billing_enabled: true,
    });
    hooks.notify_project_deleted(&ProjectDeletedNotice {
        project_name: Some("Acme Prod".to_owned()),
        project_id: Some(project_id.to_string()),
        created_by_name: Some("Alice".to_owned()),
        created_by_email: Some("alice@acme.test".to_owned()),
        plan_name: Some("Growth".to_owned()),
        subscription_status: Some("active".to_owned()),
        deletion_reason: Some("Migrating accounts".to_owned()),
        created_at: Some(Utc::now()),
    });

    // Wait briefly (polling) for all 3 spawned operator webhook posts to arrive.
    for _ in 0..40 {
        let paths: Vec<String> = operator_webhook
            .requests()
            .into_iter()
            .map(|r| r.path)
            .collect();
        if paths.iter().any(|p| p == "/user-created")
            && paths.iter().any(|p| p == "/proj-created")
            && paths.iter().any(|p| p == "/proj-deleted")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let paths: Vec<String> = operator_webhook
        .requests()
        .into_iter()
        .map(|r| r.path)
        .collect();
    assert!(paths.iter().any(|p| p == "/user-created"), "{paths:?}");
    assert!(paths.iter().any(|p| p == "/proj-created"), "{paths:?}");
    assert!(paths.iter().any(|p| p == "/proj-deleted"), "{paths:?}");

    Ok(())
}

#[tokio::test]
async fn slack_and_teams_clients_and_bot_posts_channels_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);

    // Multi-protocol mock server serving Slack, Microsoft Teams Graph/Bot/OAuth, Mattermost, Matrix.
    let mode = Arc::new(Mutex::new("ok".to_owned()));
    let mm_joined_posts = Arc::new(Mutex::new(0_usize));
    let app = Router::new().fallback({
        let mode = Arc::clone(&mode);
        let mm_posts = Arc::clone(&mm_joined_posts);
        move |req: Request<Body>| {
            let mode = Arc::clone(&mode);
            let mm_posts = Arc::clone(&mm_posts);
            async move {
                let (parts, incoming) = req.into_parts();
                let body_bytes = incoming.collect().await.map(|c| c.to_bytes().to_vec()).unwrap_or_default();
                let body_text = String::from_utf8_lossy(&body_bytes).into_owned();
                let path = parts.uri.path().to_owned();
                let query = parts.uri.query().unwrap_or("").to_owned();
                let method = parts.method.to_string();
                let m = mode.lock().clone();
                let host = parts.headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("127.0.0.1");
                let origin = format!("http://{host}");

                // --- OAuth token ---
                if path.contains("/oauth2/v2.0/token") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "access_token": "tok-1", "expires_in": 3600 }).to_string()).into_response();
                }
                // --- Slack endpoints ---
                match path.as_str() {
                    "/conversations.create" => {
                        let resp = match m.as_str() {
                            "name_taken" => json!({ "ok": false, "error": "name_taken" }),
                            "missing_id" => json!({ "ok": true, "channel": {} }),
                            _ => json!({ "ok": true, "channel": { "id": "CNEW01", "name": "inc-new" } }),
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/conversations.invite" => {
                        let resp = if body_text.contains("UFAIL") {
                            json!({ "ok": false, "error": "cant_invite_self" })
                        } else if body_text.contains("UALREADY") {
                            json!({ "ok": false, "error": "already_in_channel" })
                        } else {
                            json!({ "ok": true })
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/conversations.archive" => {
                        let resp = if m == "already_archived" {
                            json!({ "ok": false, "error": "already_archived" })
                        } else if m == "err" {
                            json!({ "ok": false, "error": "channel_not_found" })
                        } else {
                            json!({ "ok": true })
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/conversations.setTopic" | "/conversations.join" | "/views.open" | "/views.publish"
                    | "/usergroups.users.update" | "/usergroups.enable" | "/usergroups.disable"
                    | "/chat.postEphemeral" | "/chat.update" | "/response-url" => {
                        let resp = if m == "gone" {
                            json!({ "ok": false, "error": "message_not_found" })
                        } else {
                            json!({ "ok": true, "ts": "1700000001.000100", "channel": "CNEW01" })
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/conversations.info" => {
                        let resp = if m == "archived" {
                            json!({ "ok": true, "channel": { "id": "CNEW01", "name": "inc-new", "is_archived": true } })
                        } else if m == "not_found" {
                            json!({ "ok": false, "error": "channel_not_found" })
                        } else {
                            json!({ "ok": true, "channel": { "id": "CNEW01", "name": "inc-new", "topic": { "value": "Investigating", "creator": "UBOT01" } } })
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/conversations.members" => {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "ok": true, "members": ["UBOT01"], "response_metadata": { "next_cursor": "" } }).to_string()).into_response();
                    }
                    "/conversations.list" => {
                        let resp = if query.contains("cursor=p2") || body_text.contains("cursor=p2") {
                            json!({ "ok": true, "channels": [{ "id": "C02", "name": "alerts" }], "response_metadata": { "next_cursor": "" } })
                        } else {
                            json!({ "ok": true, "channels": [{ "id": "C01", "name": "general" }], "response_metadata": { "next_cursor": "p2" } })
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/conversations.history" => {
                        let resp = if body_text.contains("cursor=h2") {
                            json!({ "ok": false, "error": "ratelimited" })
                        } else {
                            json!({
                                "ok": true,
                                "messages": [{ "ts": "1700000005.000000", "user": "U01", "text": "hello world" }],
                                "has_more": true,
                                "response_metadata": { "next_cursor": "h2" }
                            })
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/conversations.replies" => {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "ok": true, "messages": [{ "ts": "1700000005.000000", "text": "reply" }] }).to_string()).into_response();
                    }
                    "/users.lookupByEmail" => {
                        let resp = if body_text.contains("missing") {
                            json!({ "ok": false, "error": "users_not_found" })
                        } else if body_text.contains("bot") {
                            json!({ "ok": true, "user": { "id": "UBOT", "is_bot": true } })
                        } else {
                            json!({ "ok": true, "user": { "id": "UFOUND1", "name": "alice" } })
                        };
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                    }
                    "/users.info" => {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "ok": true, "user": { "id": "UFOUND1", "name": "alice", "real_name": "Alice Smith", "profile": { "display_name": "Alice S" } } }).to_string()).into_response();
                    }
                    "/chat.postMessage" => {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "ok": true, "channel": "CNEW01", "ts": "1700000099.000100" }).to_string()).into_response();
                    }
                    "/auth.teams.list" => {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "ok": true, "teams": [{ "id": "TADDED1", "name": "Added WS" }] }).to_string()).into_response();
                    }
                    _ => {}
                }

                // --- Teams Graph & Bot Framework ---
                if path == "/v1.0/teams" {
                    let resp = if query.contains("page=2") {
                        json!({ "value": [{ "id": "team-2", "displayName": "" }] })
                    } else {
                        json!({
                            "value": [{ "id": "team-1", "displayName": "SRE Team" }],
                            "@odata.nextLink": format!("{origin}/v1.0/teams?page=2")
                        })
                    };
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                }
                if path.ends_with("/installedApps") {
                    return match m.as_str() {
                        "denied" => (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "error": { "code": "Authorization_RequestDenied", "message": "AccessDenied" } }).to_string()).into_response(),
                        "not_installed" => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "value": [] }).to_string()).into_response(),
                        "bad_next" => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "value": [], "@odata.nextLink": "https://evil.example/next" }).to_string()).into_response(),
                        _ => (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "value": [{ "teamsApp": { "externalId": BOT_APP_ID } }] }).to_string()).into_response(),
                    };
                }
                if path.starts_with("/v1.0/teams/") && path.ends_with("/channels") && method == "POST" {
                    if m == "name_taken" {
                        return (StatusCode::CONFLICT, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "error": { "code": "NameAlreadyExists", "message": "Channel name already exists" } }).to_string()).into_response();
                    }
                    return (StatusCode::CREATED, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "19:newch@thread.tacv2", "displayName": "inc-teams" }).to_string()).into_response();
                }
                if path.starts_with("/v1.0/teams/") && path.ends_with("/channels") && method == "GET" {
                    if m == "err" {
                        return (StatusCode::INTERNAL_SERVER_ERROR, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "error": { "code": "GeneralException", "message": "boom" } }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "value": [
                            { "id": "19:std@thread.tacv2", "displayName": "Incidents", "membershipType": "standard" },
                            { "id": "19:shared@thread.tacv2", "displayName": "SharedCh", "membershipType": "shared" }
                        ] }).to_string()).into_response();
                }
                if path.starts_with("/v1.0/teams/") && path.ends_with("/archive") {
                    if m == "err" {
                        return (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json")], "fail".to_owned()).into_response();
                    }
                    return (StatusCode::ACCEPTED, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                }
                if path.starts_with("/v1.0/teams/") && path.ends_with("/messages") {
                    if m == "err" {
                        return (StatusCode::INTERNAL_SERVER_ERROR, [(header::CONTENT_TYPE, "application/json")], "err".to_owned()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "value": [{
                            "id": "tm-1",
                            "messageType": "message",
                            "createdDateTime": "2026-01-02T03:04:05Z",
                            "from": { "user": { "id": "u1", "displayName": "Alice" } },
                            "body": { "contentType": "text", "content": "Hello Teams" }
                        }] }).to_string()).into_response();
                }
                if path.starts_with("/v1.0/teams/") && path.contains("/messages/") && path.ends_with("/replies") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "value": [{ "id": "rep-1" }] }).to_string()).into_response();
                }
                if path.starts_with("/v1.0/teams/") && path.contains("/messages/") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "root-1" }).to_string()).into_response();
                }
                if path.starts_with("/v1.0/chats/") && path.ends_with("/messages") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "value": [{ "id": "chat-msg-1" }] }).to_string()).into_response();
                }
                if path.starts_with("/v1.0/users/") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "displayName": "Bob Teams", "userPrincipalName": "bob@acme.test" }).to_string()).into_response();
                }
                if path == "/v3/conversations" && method == "POST" {
                    if m == "missing_id" {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                    }
                    if m == "err" {
                        return (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "error": { "code": "BotNotInConversationRoster", "message": "not in roster" } }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "19:dm-conv-1" }).to_string()).into_response();
                }
                if path.contains("/v3/conversations/") && path.contains("/activities") {
                    if m == "gone" {
                        return (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "error": { "code": "ActivityNotFound", "message": "gone" } }).to_string()).into_response();
                    }
                    if m == "roster" {
                        return (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "error": { "code": "ConversationNotFound", "message": "Bot is not part of the conversation roster" } }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "act-101" }).to_string()).into_response();
                }

                // --- Mattermost endpoints ---
                if path == "/api/v4/channels" && method == "POST" {
                    return match m.as_str() {
                        "403_out" => (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "api.context.permissions.app_error", "message": "forbidden" }).to_string()).into_response(),
                        "exists" => (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "store.sql_channel.save_channel.exists.app_error", "message": "exists" }).to_string()).into_response(),
                        _ => (StatusCode::CREATED, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "ch012345678901234567890123", "name": "inc-mm", "display_name": "inc-mm", "team_id": "tm012345678901234567890123", "type": "O" }).to_string()).into_response(),
                    };
                }
                if path == "/api/v4/users/me" {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "bot12345678901234567890123" }).to_string()).into_response();
                }
                if path == "/api/v4/users/me/teams" {
                    let resp = if m == "403_out" {
                        json!([{ "id": "tm999999999999999999999999" }])
                    } else {
                        json!([{ "id": "tm012345678901234567890123" }, { "id": "tm999999999999999999999999" }])
                    };
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], resp.to_string()).into_response();
                }
                if path.contains("/api/v4/teams/") && path.contains("/channels/name/") {
                    if m == "403_out" || path.ends_with("/display-only") {
                        return (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "not_found", "message": "not found" }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "ch012345678901234567890123", "name": "incidents", "display_name": "Incidents", "team_id": "tm012345678901234567890123", "type": "O" }).to_string()).into_response();
                }
                if path.contains("/api/v4/teams/") && path.ends_with("/channels") {
                    if m == "403_out" && path.contains("tm012345678901234567890123") {
                        return (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "forbidden", "message": "forbidden" }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!([{ "id": "ch012345678901234567890123", "name": "display-only", "display_name": "Display Only", "team_id": "tm012345678901234567890123", "type": "O" }]).to_string()).into_response();
                }
                if path.starts_with("/api/v4/channels/") && path.ends_with("/members") {
                    return (StatusCode::CREATED, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                }
                if path.starts_with("/api/v4/channels/") && path.ends_with("/patch") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                }
                if path.starts_with("/api/v4/channels/") && method == "DELETE" {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                }
                if path.starts_with("/api/v4/channels/") && method == "GET" {
                    if m == "archived" {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "ch012345678901234567890123", "name": "inc", "delete_at": 1700000000 }).to_string()).into_response();
                    }
                    if m == "malformed" {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "ch012345678901234567890123", "name": "inc", "display_name": "Inc", "header": "MM Topic", "type": if m == "private403" { "P" } else { "O" } }).to_string()).into_response();
                }
                if path == "/api/v4/posts" && method == "POST" {
                    let mut count = mm_posts.lock();
                    *count += 1;
                    if (m == "autojoin" && *count == 1) || m == "private403" {
                        return (StatusCode::FORBIDDEN, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "api.context.permissions.app_error", "message": "not in channel" }).to_string()).into_response();
                    }
                    if body_text.contains("root_id") && m == "thread_gone" {
                        return (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "api.post.create_post.root_id.app_error", "message": "root gone" }).to_string()).into_response();
                    }
                    return (StatusCode::CREATED, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "ps012345678901234567890123" }).to_string()).into_response();
                }
                if path.starts_with("/api/v4/posts/") && path.ends_with("/patch") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                }
                if path.starts_with("/api/v4/users/email/") {
                    if path.contains("guest") {
                        return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "id": "us012345678901234567890123", "roles": "system_guest" }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "us012345678901234567890123", "roles": "system_user" }).to_string()).into_response();
                }
                if path.starts_with("/api/v4/users/") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "username": "mm_alice" }).to_string()).into_response();
                }

                // --- Matrix endpoints ---
                if path == "/_matrix/client/v3/createRoom" {
                    if m == "in_use" {
                        return (StatusCode::BAD_REQUEST, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "errcode": "M_ROOM_IN_USE", "error": "Room alias already taken" }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "room_id": "!room1:matrix.test" }).to_string()).into_response();
                }
                if path.contains("/_matrix/client/v3/directory/room/") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "room_id": "!room1:matrix.test" }).to_string()).into_response();
                }
                if path == "/_matrix/client/v3/joined_rooms" {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "joined_rooms": ["!room1:matrix.test"] }).to_string()).into_response();
                }
                if path.ends_with("/state/m.room.name") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "name": "Incidents Room" }).to_string()).into_response();
                }
                if path.ends_with("/state/m.room.topic") {
                    if method == "GET" && m == "404_topic" {
                        return (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "errcode": "M_NOT_FOUND", "error": "No topic" }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "topic": "Matrix Topic" }).to_string()).into_response();
                }
                if path.contains("/send/m.room.message/") {
                    if m == "thread_gone" && body_text.contains("m.thread") {
                        return (StatusCode::NOT_FOUND, [(header::CONTENT_TYPE, "application/json")],
                            json!({ "errcode": "M_NOT_FOUND", "error": "gone" }).to_string()).into_response();
                    }
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "event_id": "$ev1" }).to_string()).into_response();
                }
                if path.ends_with("/invite") || path.ends_with("/leave") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response();
                }

                (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], "{}".to_owned()).into_response()
            }
        }
    });
    let base_url = serve(app).await?;

    // 1) Direct SlackClient coverage across missed methods
    let slack = SlackClient::new(base_url.clone(), false);
    let created = slack
        .conversations_create("xoxb-1", "inc-new", true)
        .await?;
    assert_eq!(created.id, "CNEW01");
    *mode.lock() = "missing_id".to_owned();
    assert!(matches!(
        slack.conversations_create("xoxb-1", "inc-new", false).await,
        Err(SlackError::Api { .. })
    ));
    *mode.lock() = "ok".to_owned();
    slack
        .conversations_invite(
            "xoxb-1",
            "CNEW01",
            &["U1".to_owned(), "UALREADY".to_owned()],
        )
        .await?;
    slack
        .conversations_invite("xoxb-1", "CNEW01", &["U1".to_owned(), "UFAIL".to_owned()])
        .await?;
    slack.conversations_archive("xoxb-1", "CNEW01").await?;
    *mode.lock() = "already_archived".to_owned();
    slack.conversations_archive("xoxb-1", "CNEW01").await?;
    *mode.lock() = "err".to_owned();
    assert!(slack
        .conversations_archive("xoxb-1", "CNEW01")
        .await
        .is_err());
    *mode.lock() = "ok".to_owned();
    slack
        .conversations_set_topic("xoxb-1", "CNEW01", "New topic")
        .await?;
    slack.conversations_join("xoxb-1", "CNEW01").await?;
    let (listed, next_cur) = slack
        .conversations_list("xoxb-1", "public_channel", None)
        .await?;
    assert_eq!(listed.len(), 1);
    assert_eq!(next_cur.as_deref(), Some("p2"));
    let (listed_p2, _) = slack
        .conversations_list("xoxb-1", "public_channel", Some("p2"))
        .await?;
    assert_eq!(listed_p2.len(), 1);
    let single = slack
        .message_at("xoxb-1", "CNEW01", "1700000005.000000")
        .await?;
    assert_eq!(
        single
            .as_ref()
            .and_then(|v| v.get("text"))
            .and_then(Value::as_str),
        Some("hello world")
    );
    // Multi-page history where page 2 errors -> keeps page 1
    let hist = slack.channel_messages("xoxb-1", "CNEW01", 10, None).await?;
    assert_eq!(hist.len(), 1);
    assert_eq!(
        slack
            .conversations_replies("xoxb-1", "CNEW01", "1700000005.000000")
            .await?
            .len(),
        1
    );
    assert_eq!(
        slack
            .conversations_history_raw("xoxb-1", "CNEW01", 5)
            .await?
            .len(),
        1
    );
    slack
        .views_open("xoxb-1", "trig-1", &json!({ "type": "modal" }))
        .await?;
    slack
        .views_publish("xoxb-1", "U1", &json!({ "type": "home" }), None)
        .await?;
    slack
        .usergroups_users_update("xoxb-1", "S1", &["U1".to_owned()])
        .await?;
    slack.usergroups_enable("xoxb-1", "S1").await?;
    slack.usergroups_disable("xoxb-1", "S1").await?;
    assert_eq!(
        slack
            .users_lookup_by_email("xoxb-1", "alice@acme.test")
            .await?,
        Some("UFOUND1".to_owned())
    );
    assert_eq!(
        slack
            .users_lookup_by_email("xoxb-1", "missing@acme.test")
            .await?,
        None
    );
    assert_eq!(
        slack.users_info_name("xoxb-1", "UFOUND1").await?,
        Some("alice".to_owned())
    );
    slack
        .chat_post_ephemeral("xoxb-1", "CNEW01", "U1", "psst", None, None)
        .await?;
    slack
        .post_response_url(
            &format!("{base_url}/response-url"),
            &json!({ "text": "hi" }),
        )
        .await?;
    // Host-enforced client refuses non-Slack response_url
    let strict_slack = SlackClient::default();
    assert!(strict_slack
        .post_response_url(&format!("{base_url}/response-url"), &json!({}))
        .await
        .is_err());

    // 2) Direct MicrosoftTeamsClient coverage across missed methods
    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = Some(base_url.clone());
    teams.graph_origin_override = Some(base_url.clone());
    teams.retry_base_delay = Duration::from_millis(1);
    teams.retry_max_delay = Duration::from_millis(2);
    let (cid, cname) = teams
        .create_team_channel("gtok", "team-1", "inc-teams", Some("desc"))
        .await?;
    assert_eq!(cid, "19:newch@thread.tacv2");
    assert_eq!(cname, "inc-teams");
    let chs = teams.list_team_channels("gtok", "team-1").await?;
    assert_eq!(chs.len(), 2);
    let msgs = teams
        .channel_messages("gtok", "team-1", "19:std@thread.tacv2", 10, None)
        .await?;
    assert_eq!(msgs.len(), 1);
    assert_eq!(
        teams.chat_messages_raw("gtok", "19:chat", 5).await?.len(),
        1
    );
    assert_eq!(
        teams
            .channel_thread_messages_raw("gtok", "team-1", "19:std@thread.tacv2", "root-1", 5)
            .await?
            .len(),
        2
    );
    teams
        .archive_team_channel("gtok", "team-1", "19:std@thread.tacv2")
        .await?;
    let conv_id = teams
        .create_personal_conversation(
            Some(&base_url),
            &app_of(TEAMS_TENANT),
            "bot-tok",
            "29:user",
            TEAMS_TENANT,
        )
        .await?;
    assert_eq!(conv_id, "19:dm-conv-1");
    let updated_id = teams
        .update_proactive_card(
            Some(&base_url),
            "19:dm-conv-1",
            "act-1",
            "bot-tok",
            "Incident",
            "Updated body",
            &[TeamsCardButton {
                title: "Ack".to_owned(),
                url: None,
                data: Some(json!({ "actionId": "Ack", "actionValue": "1" })),
            }],
        )
        .await?;
    assert_eq!(updated_id, "act-1");
    *mode.lock() = "err".to_owned();
    assert!(teams.list_team_channels("gtok", "team-1").await.is_err());
    assert!(teams
        .channel_messages("gtok", "team-1", "19:std@thread.tacv2", 10, None)
        .await
        .is_err());
    assert!(teams
        .archive_team_channel("gtok", "team-1", "19:std@thread.tacv2")
        .await
        .is_err());
    assert!(teams
        .create_personal_conversation(
            Some(&base_url),
            &app_of(TEAMS_TENANT),
            "bot-tok",
            "29:user",
            TEAMS_TENANT
        )
        .await
        .is_err());
    *mode.lock() = "missing_id".to_owned();
    assert!(teams
        .create_personal_conversation(
            Some(&base_url),
            &app_of(TEAMS_TENANT),
            "bot-tok",
            "29:user",
            TEAMS_TENANT
        )
        .await
        .is_err());
    *mode.lock() = "ok".to_owned();

    // 3) WorkspaceBotPosts across all 4 workspaces + SSRF refusal
    let project_id = insert_project(&pool, "BotPosts Project").await?;
    insert_project_auth(
        &pool,
        project_id,
        "Slack",
        SLACK_TEAM,
        "xoxb-1",
        json!({
            "botUserId": "UBOT01",
            "enterpriseId": SLACK_ORG,
            "enterpriseName": "Acme Grid",
            "isEnterpriseInstall": true,
            "workspaces": [{ "id": "TADDED1", "name": "Added WS" }],
            "workspacesReadAt": Utc::now().to_rfc3339()
        }),
    )
    .await?;
    insert_project_auth(&pool, project_id, "MicrosoftTeams", TEAMS_TENANT, "gtok", json!({
        "botId": "28:bot",
        "installedTeams": { "team-1": { "id": "team-1", "graphTeamId": "team-1", "teamsThreadId": "19:t1", "serviceUrl": base_url } },
        "availableChats": { "19:chat1": { "id": "19:chat1", "serviceUrl": base_url } }
    })).await?;
    insert_project_auth(
        &pool,
        project_id,
        "Mattermost",
        &base_url,
        &json!({ "accessToken": "mm-tok" }).to_string(),
        json!({
            "serverUrl": base_url,
            "teamId": "tm012345678901234567890123"
        }),
    )
    .await?;
    insert_project_auth(
        &pool,
        project_id,
        "Matrix",
        &base_url,
        &json!({ "accessToken": "mx-tok" }).to_string(),
        json!({
            "homeserverUrl": base_url,
            "roomVisibility": "public"
        }),
    )
    .await?;

    let bot_posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
        .with_slack_client(slack.clone())
        .with_teams_client(teams.clone())
        .with_teams_app(TeamsAppCredentials {
            client_id: Some(BOT_APP_ID.to_owned()),
            client_secret: Some("sec".to_owned()),
            tenant_id: Some(TEAMS_TENANT.to_owned()),
        })
        .with_ssrf_policy(localhost_ssrf_policy());

    let slack_auth = bot_posts
        .project_auth(project_id, WorkspaceType::Slack)
        .await?
        .ok_or("no slack auth")?;
    let teams_auth = bot_posts
        .project_auth(project_id, WorkspaceType::MicrosoftTeams)
        .await?
        .ok_or("no teams auth")?;
    let mm_auth = bot_posts
        .project_auth(project_id, WorkspaceType::Mattermost)
        .await?
        .ok_or("no mm auth")?;
    let mx_auth = bot_posts
        .project_auth(project_id, WorkspaceType::Matrix)
        .await?
        .ok_or("no mx auth")?;

    // create_channel across all 4 + error paths
    let sc = bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Slack,
            &slack_auth,
            "inc-1",
            false,
            Some("TADDED1"),
        )
        .await
        .map_err(|e| e.reason)?;
    assert_eq!(sc.id, "CNEW01");
    let not_added = bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Slack,
            &slack_auth,
            "inc-1",
            false,
            Some("TREMOVED"),
        )
        .await;
    assert!(not_added.is_err_and(|e| e.is_workspace_not_added));
    assert!(bot_posts
        .create_channel(
            project_id,
            WorkspaceType::MicrosoftTeams,
            &teams_auth,
            "inc-1",
            false,
            None
        )
        .await
        .is_err());
    let tc = bot_posts
        .create_channel(
            project_id,
            WorkspaceType::MicrosoftTeams,
            &teams_auth,
            "inc-1",
            false,
            Some("team-1"),
        )
        .await
        .map_err(|e| e.reason)?;
    assert_eq!(tc.id, "19:newch@thread.tacv2");
    *mode.lock() = "name_taken".to_owned();
    assert!(bot_posts
        .create_channel(
            project_id,
            WorkspaceType::MicrosoftTeams,
            &teams_auth,
            "inc-1",
            false,
            Some("team-1")
        )
        .await
        .is_err_and(|e| e.is_name_taken));
    *mode.lock() = "ok".to_owned();
    let mc = bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Mattermost,
            &mm_auth,
            "inc-mm",
            false,
            None,
        )
        .await
        .map_err(|e| e.reason)?;
    assert_eq!(mc.id, "ch012345678901234567890123");
    *mode.lock() = "403_out".to_owned();
    assert!(bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Mattermost,
            &mm_auth,
            "inc-mm",
            false,
            None
        )
        .await
        .is_err());
    assert!(bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Mattermost,
            &mm_auth,
            "inc-mm",
            false,
            Some("tm999999999999999999999999")
        )
        .await
        .is_err());
    *mode.lock() = "exists".to_owned();
    assert!(bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Mattermost,
            &mm_auth,
            "inc-mm",
            false,
            None
        )
        .await
        .is_err_and(|e| e.is_name_taken));
    *mode.lock() = "ok".to_owned();
    let xc = bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Matrix,
            &mx_auth,
            "inc-mx",
            false,
            None,
        )
        .await
        .map_err(|e| e.reason)?;
    assert_eq!(xc.id, "!room1:matrix.test");
    *mode.lock() = "in_use".to_owned();
    assert!(bot_posts
        .create_channel(
            project_id,
            WorkspaceType::Matrix,
            &mx_auth,
            "inc-mx",
            false,
            None
        )
        .await
        .is_err_and(|e| e.is_name_taken));
    *mode.lock() = "ok".to_owned();

    // invite, account_by_email, name_of_account, topic, set_topic, update_message, archive_channel
    bot_posts
        .invite(WorkspaceType::Slack, &slack_auth, "CNEW01", "U1")
        .await?;
    bot_posts
        .invite(
            WorkspaceType::Mattermost,
            &mm_auth,
            "ch012345678901234567890123",
            "us012345678901234567890123",
        )
        .await?;
    bot_posts
        .invite(
            WorkspaceType::Matrix,
            &mx_auth,
            "!room1:matrix.test",
            "@alice:matrix.test",
        )
        .await?;
    assert!(bot_posts
        .invite(WorkspaceType::MicrosoftTeams, &teams_auth, "19:std", "u1")
        .await
        .is_err());

    assert_eq!(
        bot_posts
            .account_by_email(WorkspaceType::Slack, &slack_auth, "alice@acme.test")
            .await?,
        Some("UFOUND1".to_owned())
    );
    assert_eq!(
        bot_posts
            .account_by_email(WorkspaceType::Slack, &slack_auth, "bot@acme.test")
            .await?,
        None
    );
    assert_eq!(
        bot_posts
            .account_by_email(WorkspaceType::Mattermost, &mm_auth, "alice@acme.test")
            .await?,
        Some("us012345678901234567890123".to_owned())
    );
    assert_eq!(
        bot_posts
            .account_by_email(WorkspaceType::Mattermost, &mm_auth, "guest@acme.test")
            .await?,
        None
    );
    assert_eq!(
        bot_posts
            .account_by_email(WorkspaceType::Matrix, &mx_auth, "alice@acme.test")
            .await?,
        None
    );

    assert_eq!(
        bot_posts
            .name_of_account(project_id, WorkspaceType::Slack, &slack_auth, "U1")
            .await?,
        Some("alice".to_owned())
    );
    assert_eq!(
        bot_posts
            .name_of_account(project_id, WorkspaceType::MicrosoftTeams, &teams_auth, "u1")
            .await?,
        Some("Bob Teams".to_owned())
    );
    assert_eq!(
        bot_posts
            .name_of_account(project_id, WorkspaceType::Mattermost, &mm_auth, "us01")
            .await?,
        Some("mm_alice".to_owned())
    );
    assert_eq!(
        bot_posts
            .name_of_account(project_id, WorkspaceType::Matrix, &mx_auth, "@alice:m")
            .await?,
        Some("@alice:m".to_owned())
    );

    assert_eq!(
        bot_posts
            .topic(WorkspaceType::Slack, &slack_auth, "CNEW01")
            .await?
            .map(|t| t.text),
        Some("Investigating".to_owned())
    );
    assert_eq!(
        bot_posts
            .topic(
                WorkspaceType::Mattermost,
                &mm_auth,
                "ch012345678901234567890123"
            )
            .await?
            .map(|t| t.text),
        Some("MM Topic".to_owned())
    );
    assert_eq!(
        bot_posts
            .topic(WorkspaceType::Matrix, &mx_auth, "!room1:matrix.test")
            .await?
            .map(|t| t.text),
        Some("Matrix Topic".to_owned())
    );
    assert_eq!(
        bot_posts
            .topic(WorkspaceType::MicrosoftTeams, &teams_auth, "19:std")
            .await?,
        None
    );
    *mode.lock() = "404_topic".to_owned();
    assert_eq!(
        bot_posts
            .topic(WorkspaceType::Matrix, &mx_auth, "!room1:matrix.test")
            .await?
            .map(|t| t.text),
        Some(String::new())
    );
    *mode.lock() = "ok".to_owned();

    bot_posts
        .set_topic(WorkspaceType::Slack, &slack_auth, "CNEW01", "T1")
        .await?;
    bot_posts
        .set_topic(
            WorkspaceType::Mattermost,
            &mm_auth,
            "ch012345678901234567890123",
            "T2",
        )
        .await?;
    bot_posts
        .set_topic(WorkspaceType::Matrix, &mx_auth, "!room1:matrix.test", "T3")
        .await?;
    assert!(bot_posts
        .set_topic(WorkspaceType::MicrosoftTeams, &teams_auth, "19:std", "T4")
        .await
        .is_err());

    let blocks = [PostBlock::Markdown("Updated status".to_owned())];
    bot_posts
        .update_message(
            WorkspaceType::Slack,
            &slack_auth,
            &MessagePlace {
                channel_id: "CNEW01",
                team_id: None,
                is_chat: false,
                message_id: "1700000001.000100",
                parent_message_id: None,
            },
            &blocks,
            Some("Updated"),
        )
        .await
        .map_err(|e| e.reason)?;
    bot_posts
        .update_message(
            WorkspaceType::MicrosoftTeams,
            &teams_auth,
            &MessagePlace {
                channel_id: "19:std",
                team_id: Some("team-1"),
                is_chat: false,
                message_id: "act-1",
                parent_message_id: Some("root-1"),
            },
            &blocks,
            Some("Updated"),
        )
        .await
        .map_err(|e| e.reason)?;
    bot_posts
        .update_message(
            WorkspaceType::MicrosoftTeams,
            &teams_auth,
            &MessagePlace {
                channel_id: "19:chat1",
                team_id: None,
                is_chat: true,
                message_id: "act-2",
                parent_message_id: None,
            },
            &blocks,
            None,
        )
        .await
        .map_err(|e| e.reason)?;
    bot_posts
        .update_message(
            WorkspaceType::Mattermost,
            &mm_auth,
            &MessagePlace {
                channel_id: "ch012345678901234567890123",
                team_id: None,
                is_chat: false,
                message_id: "ps012345678901234567890123",
                parent_message_id: None,
            },
            &blocks,
            None,
        )
        .await
        .map_err(|e| e.reason)?;
    bot_posts
        .update_message(
            WorkspaceType::Matrix,
            &mx_auth,
            &MessagePlace {
                channel_id: "!room1:matrix.test",
                team_id: None,
                is_chat: false,
                message_id: "$ev1",
                parent_message_id: None,
            },
            &blocks,
            None,
        )
        .await
        .map_err(|e| e.reason)?;
    *mode.lock() = "gone".to_owned();
    assert!(bot_posts
        .update_message(
            WorkspaceType::Slack,
            &slack_auth,
            &MessagePlace {
                channel_id: "CNEW01",
                team_id: None,
                is_chat: false,
                message_id: "1700000001.000100",
                parent_message_id: None
            },
            &blocks,
            None
        )
        .await
        .is_err_and(|e| e.is_gone));
    assert!(bot_posts
        .update_message(
            WorkspaceType::MicrosoftTeams,
            &teams_auth,
            &MessagePlace {
                channel_id: "19:chat1",
                team_id: None,
                is_chat: true,
                message_id: "act-2",
                parent_message_id: None
            },
            &blocks,
            None
        )
        .await
        .is_err_and(|e| e.is_gone));
    *mode.lock() = "ok".to_owned();

    bot_posts
        .archive_channel(WorkspaceType::Slack, &slack_auth, "CNEW01")
        .await?;
    bot_posts
        .archive_channel(
            WorkspaceType::Mattermost,
            &mm_auth,
            "ch012345678901234567890123",
        )
        .await?;
    bot_posts
        .archive_channel(WorkspaceType::Matrix, &mx_auth, "!room1:matrix.test")
        .await?;
    assert!(bot_posts
        .archive_channel(WorkspaceType::MicrosoftTeams, &teams_auth, "19:std")
        .await
        .is_err());

    // does_channel_exist across all 4 + refresh_teams pagination
    assert!(
        bot_posts
            .does_channel_exist(
                project_id,
                WorkspaceType::Slack,
                "#general",
                Some("TADDED1")
            )
            .await?
    );
    assert!(
        bot_posts
            .does_channel_exist(
                project_id,
                WorkspaceType::MicrosoftTeams,
                "Incidents",
                Some("team-1")
            )
            .await?
    );
    assert!(bot_posts
        .does_channel_exist(project_id, WorkspaceType::MicrosoftTeams, "Incidents", None)
        .await
        .is_err());
    assert!(
        bot_posts
            .does_channel_exist(project_id, WorkspaceType::Mattermost, "~incidents", None)
            .await?
    );
    assert!(
        bot_posts
            .does_channel_exist(project_id, WorkspaceType::Mattermost, "display-only", None)
            .await?
    );
    assert!(
        bot_posts
            .does_channel_exist(
                project_id,
                WorkspaceType::Matrix,
                "#incidents:matrix.test",
                None
            )
            .await?
    );
    assert!(
        bot_posts
            .does_channel_exist(project_id, WorkspaceType::Matrix, "Incidents Room", None)
            .await?
    );
    let refreshed = bot_posts.refresh_teams(project_id, &teams_auth).await?;
    assert_eq!(refreshed.len(), 2);

    // Post flows: Mattermost auto-join + private 403 + thread gone; Matrix thread gone; Teams shared channel + roster rejection; strict SSRF refusal
    *mode.lock() = "autojoin".to_owned();
    *mm_joined_posts.lock() = 0;
    let mm_names = vec!["incidents".to_owned()];
    let mut mm_post = BotPost::new(WorkspaceType::Mattermost, &blocks);
    mm_post.channel_names = &mm_names;
    let mm_res = bot_posts.post(project_id, &mm_post).await;
    assert_eq!(mm_res.threads.len(), 1);

    *mode.lock() = "thread_gone".to_owned();
    let mm_ids = vec!["ch012345678901234567890123".to_owned()];
    let mut mm_thread_map = HashMap::new();
    mm_thread_map.insert(
        "ch012345678901234567890123".to_owned(),
        "ps999999999999999999999999".to_owned(),
    );
    let mut mm_tpost = BotPost::new(WorkspaceType::Mattermost, &blocks);
    mm_tpost.channel_ids = &mm_ids;
    mm_tpost.threads = Some(&mm_thread_map);
    let mm_tres = bot_posts.post(project_id, &mm_tpost).await;
    assert!(mm_tres
        .threads
        .iter()
        .any(|t| t.channel_id == "ch012345678901234567890123" && t.is_thread_gone));

    let mx_ids = vec!["!room1:matrix.test".to_owned()];
    let mut mx_thread_map = HashMap::new();
    mx_thread_map.insert("!room1:matrix.test".to_owned(), "$old_root".to_owned());
    let mut mx_tpost = BotPost::new(WorkspaceType::Matrix, &blocks);
    mx_tpost.channel_ids = &mx_ids;
    mx_tpost.threads = Some(&mx_thread_map);
    let mx_tres = bot_posts.post(project_id, &mx_tpost).await;
    assert!(mx_tres
        .threads
        .iter()
        .any(|t| t.channel_id == "!room1:matrix.test" && t.is_thread_gone));

    // Teams shared channel refusal & roster rejection with stale install re-check
    *mode.lock() = "ok".to_owned();
    let t_shared = vec!["SharedCh".to_owned()];
    let mut t_spost = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
    t_spost.channel_names = &t_shared;
    t_spost.team_id = Some("team-1");
    let t_sres = bot_posts.post(project_id, &t_spost).await;
    assert!(t_sres
        .errors
        .iter()
        .any(|e| e.error.contains("shared channel")));

    *mode.lock() = "roster".to_owned();
    let t_inc = vec!["Incidents".to_owned()];
    let mut t_rpost = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
    t_rpost.channel_names = &t_inc;
    t_rpost.team_id = Some("team-1");
    let t_rres = bot_posts.post(project_id, &t_rpost).await;
    assert!(!t_rres.errors.is_empty());

    // Strict SSRF policy blocks private localhost Mattermost server
    let strict_posts = bot_posts.clone().with_ssrf_policy(SsrfPolicy::default());
    let ssrf_res = strict_posts.post(project_id, &mm_post).await;
    assert!(!ssrf_res.errors.is_empty());

    Ok(())
}

/// One run of the job that reads the channels for reactions, with time for all of them. How many
/// notes it saved.
pub(crate) async fn save_all_notes(sync: &MicrosoftTeamsReactionNotes) -> Result<u64, sqlx::Error> {
    let mut saved = 0;
    for channel in sync.watched_channels().await? {
        saved += sync.save_notes_of(&channel).await;
    }
    Ok(saved)
}

#[tokio::test]
async fn teams_reaction_notes_and_message_markdown_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);

    let project_id = insert_project(&pool, "Reactions Project").await?;
    let responder = insert_user(&pool, "Rita React", "rita-react@example.test").await?;
    let viewer = insert_user(&pool, "Vic React", "vic-react@example.test").await?;
    insert_team_with_member(&pool, project_id, "Ops", "ProjectOwner", responder).await?;
    insert_team_with_member(&pool, project_id, "View", "Viewer", viewer).await?;

    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Investigating', $3, '#f00', 1, true, false, NOW(), NOW(), 1)"#,
    )
    .bind(inc_state).bind(project_id).bind(format!("is-{}", inc_state.simple()))
    .execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev1', $3, '#f00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev).bind(project_id).bind(format!("isev-{}", inc_sev.simple()))
    .execute(&pool).await?;

    let public_inc = Uuid::new_v4();
    let private_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId", "isPrivate", "postUpdatesToWorkspaceChannels", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Public Outage', $3, 10, 'INC-10', $4, $5, false, $6, NOW(), NOW(), 1)"#,
    )
    .bind(public_inc).bind(project_id).bind(format!("inc-{}", public_inc.simple()))
    .bind(inc_state).bind(inc_sev)
    .bind(json!([{ "id": "19:pubch@thread.tacv2", "name": "inc-10", "teamId": "teamr1", "workspaceType": "MicrosoftTeams" }]))
    .execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId", "incidentSeverityId", "isPrivate", "postUpdatesToWorkspaceChannels", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Private Breach', $3, 11, 'INC-11', $4, $5, true, $6, NOW(), NOW(), 1)"#,
    )
    .bind(private_inc).bind(project_id).bind(format!("inc-{}", private_inc.simple()))
    .bind(inc_state).bind(inc_sev)
    .bind(json!([{ "id": "19:privch@thread.tacv2", "name": "inc-11", "teamId": "teamr1", "workspaceType": "MicrosoftTeams" }]))
    .execute(&pool).await?;

    // Give responder ownership of the private incident so they can save notes on it.
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4()).bind(project_id).bind(private_inc).bind(responder)
    .execute(&pool).await?;

    let now_rfc = Utc::now().to_rfc3339();
    let stale_rfc = (Utc::now() - ChronoDuration::hours(30)).to_rfc3339();
    let old_notice_rfc = (Utc::now() - ChronoDuration::minutes(30)).to_rfc3339();
    let bot_replies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let mock_graph = Router::new().fallback({
        let bot_replies = Arc::clone(&bot_replies);
        let now_rfc = now_rfc.clone();
        let stale_rfc = stale_rfc.clone();
        let old_notice_rfc = old_notice_rfc.clone();
        move |req: Request<Body>| {
            let bot_replies = Arc::clone(&bot_replies);
            let now_rfc = now_rfc.clone();
            let stale_rfc = stale_rfc.clone();
            let old_notice_rfc = old_notice_rfc.clone();
            async move {
                let (parts, incoming) = req.into_parts();
                let body = incoming.collect().await.map(|c| c.to_bytes().to_vec()).unwrap_or_default();
                let path = parts.uri.path().to_owned();
                if path.contains("/oauth2/v2.0/token") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "access_token": "gtok", "expires_in": 3600 }).to_string()).into_response();
                }
                if path.contains("/v3/conversations/") && path.ends_with("/activities") {
                    bot_replies.lock().push(String::from_utf8_lossy(&body).into_owned());
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")],
                        json!({ "id": "reply-1" }).to_string()).into_response();
                }
                if path.contains("pubch") && path.ends_with("/messages") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], json!({
                        "value": [
                            {
                                "id": "msg-priv",
                                "messageType": "message",
                                "createdDateTime": now_rfc,
                                "from": { "user": { "id": TEAMS_RESPONDER, "displayName": "Rita" } },
                                "body": { "contentType": "html", "content": "<p>Root cause: <b>bad migration</b></p>" },
                                "reactions": [
                                    { "reactionType": "📌", "createdDateTime": now_rfc, "user": { "user": { "id": TEAMS_RESPONDER, "displayName": "Rita" } } }
                                ]
                            },
                            {
                                "id": "msg-pub",
                                "messageType": "message",
                                "createdDateTime": now_rfc,
                                "from": { "user": { "id": TEAMS_RESPONDER, "displayName": "Rita" } },
                                "body": { "contentType": "text", "content": "Investigating checkout latency" },
                                "reactions": [
                                    { "reactionType": "📣", "createdDateTime": now_rfc, "user": { "user": { "id": TEAMS_RESPONDER, "displayName": "Rita" } } }
                                ]
                            },
                            {
                                "id": "msg-unconn",
                                "messageType": "message",
                                "createdDateTime": now_rfc,
                                "from": { "user": { "id": TEAMS_STRANGER, "displayName": "Sam" } },
                                "body": { "contentType": "text", "content": "Unconnected message" },
                                "reactions": [
                                    { "reactionType": "📌", "createdDateTime": now_rfc, "user": { "user": { "id": TEAMS_STRANGER, "displayName": "Sam" } } },
                                    { "reactionType": "📌", "createdDateTime": now_rfc, "user": { "user": { "id": TEAMS_VIEWER, "displayName": "Vic" } } },
                                    { "reactionType": "📌", "createdDateTime": stale_rfc, "user": { "user": { "id": TEAMS_RESPONDER, "displayName": "Rita" } } }
                                ]
                            },
                            {
                                "id": "msg-old-notice",
                                "messageType": "message",
                                "createdDateTime": old_notice_rfc,
                                "from": { "user": { "id": TEAMS_VIEWER, "displayName": "Vic" } },
                                "body": { "contentType": "text", "content": "Older reaction" },
                                "reactions": [
                                    { "reactionType": "📌", "createdDateTime": old_notice_rfc, "user": { "user": { "id": TEAMS_VIEWER, "displayName": "Vic" } } }
                                ]
                            }
                        ]
                    }).to_string()).into_response();
                }
                if path.contains("privch") && path.ends_with("/messages") {
                    return (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], json!({
                        "value": [{
                            "id": "msg-downgrade",
                            "messageType": "message",
                            "createdDateTime": now_rfc,
                            "from": { "user": { "id": TEAMS_RESPONDER, "displayName": "Rita" } },
                            "body": { "contentType": "text", "content": "Sensitive finding" },
                            "reactions": [
                                { "reactionType": "📣", "createdDateTime": now_rfc, "user": { "user": { "id": TEAMS_RESPONDER, "displayName": "Rita" } } }
                            ]
                        }]
                    }).to_string()).into_response();
                }
                (StatusCode::OK, [(header::CONTENT_TYPE, "application/json")], json!({ "value": [] }).to_string()).into_response()
            }
        }
    });
    let graph_url = serve(mock_graph).await?;

    insert_project_auth(&pool, project_id, "MicrosoftTeams", TEAMS_TENANT, "gtok", json!({
        "botId": "28:bot",
        "installedTeams": { "teamr1": { "id": "teamr1", "graphTeamId": "teamr1", "teamsThreadId": "19:tr1", "serviceUrl": graph_url } }
    })).await?;
    insert_user_auth(
        &pool,
        project_id,
        responder,
        "MicrosoftTeams",
        TEAMS_RESPONDER,
    )
    .await?;
    insert_user_auth(&pool, project_id, viewer, "MicrosoftTeams", TEAMS_VIEWER).await?;

    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = Some(graph_url.clone());
    teams.graph_origin_override = Some(graph_url.clone());
    teams.retry_base_delay = Duration::from_millis(1);
    teams.retry_max_delay = Duration::from_millis(2);
    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
        .with_teams_client(teams)
        .with_teams_app(TeamsAppCredentials {
            client_id: Some(BOT_APP_ID.to_owned()),
            client_secret: Some("sec".to_owned()),
            tenant_id: Some(TEAMS_TENANT.to_owned()),
        });
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let sync = MicrosoftTeamsReactionNotes::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::clone(&cache) as Arc<dyn ou_cache::AtomicCacheBackend>,
        posts,
        "https://app.oneuptime.test/dashboard",
        "OneUptime",
    );
    assert!(format!("{sync:?}").contains("dashboard_url"));

    // First sync saves 3 notes (private + public on public_inc, downgraded private on private_inc),
    // prompts unconnected user once, and replies to viewer refusal.
    let saved_1 = save_all_notes(&sync).await?;
    assert_eq!(saved_1, 3, "expected 3 saved reaction notes");
    // Second sync is fully deduplicated -> 0 new notes.
    let saved_2 = save_all_notes(&sync).await?;
    assert_eq!(saved_2, 0);

    let replies = bot_replies.lock().clone();
    assert!(
        replies
            .iter()
            .any(|r| r.contains("Connect Microsoft Teams") || r.contains("connect")),
        "expected connect prompt reply: {replies:?}"
    );
    assert!(
        replies.iter().any(|r| r.contains("private")),
        "expected private-downgrade reply: {replies:?}"
    );

    // Thorough `teams_message_markdown` coverage: HTML, attachments (reference, messageReference, adaptive card), message_url validation, author, posted_at, read_time.
    let rich_msg = json!({
        "subject": "Incident Update",
        "webUrl": "https://teams.microsoft.com/l/message/19:ch/123",
        "createdDateTime": "2026-01-02T03:04:05Z",
        "from": { "application": { "displayName": "DeployBot" } },
        "body": {
            "contentType": "html",
            "content": "<p>Hello <b>bold</b> <i>italic</i> <s>strike</s> <code>code</code> <at id=\"0\">Alice</at> <a href=\"https://example.com\">link</a><br/>line2</p><blockquote>Quoted line</blockquote><pre><code>let x = 1;</code></pre><ol><li>First<ul><li>Nested</li></ul></li></ol><img src=\"https://graph.microsoft.com/hosted/img.png\" alt=\"chart\"/>"
        },
        "attachments": [
            { "contentType": "reference", "name": "runbook.pdf", "contentUrl": "https://sharepoint.example/runbook.pdf" },
            { "contentType": "messageReference", "content": "{\"messagePreview\":\"Quoted previous message\",\"messageSender\":{\"user\":{\"displayName\":\"Bob\"}}}" },
            {
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": json!({
                    "type": "AdaptiveCard",
                    "body": [
                        { "type": "TextBlock", "text": "Card Heading" },
                        { "type": "FactSet", "facts": [{ "title": "Service", "value": "Checkout" }] },
                        { "type": "Container", "items": [{ "type": "ColumnSet", "columns": [{ "items": [{ "type": "TextBlock", "text": "In column" }] }] }] }
                    ],
                    "actions": [{ "type": "Action.OpenUrl", "title": "View Dash", "url": "https://dash.example/1" }]
                }).to_string()
            }
        ]
    });
    let md_private = to_markdown(&rich_msg, false);
    assert!(md_private.contains("Incident Update"), "{md_private}");
    assert!(md_private.contains("runbook.pdf"), "{md_private}");
    assert!(md_private.contains("Card Heading"), "{md_private}");
    assert!(md_private.contains("Checkout"), "{md_private}");
    assert!(md_private.contains("In column"), "{md_private}");
    assert!(md_private.contains("chart"), "{md_private}");
    assert!(
        md_private.contains("Quoted previous message"),
        "{md_private}"
    );
    let md_public = to_markdown(&rich_msg, true);
    assert!(
        !md_public.contains("runbook.pdf"),
        "public note must omit attachments: {md_public}"
    );

    let app_author = author(&rich_msg);
    assert_eq!(app_author.teams_user_id, None);
    assert_eq!(app_author.name.as_deref(), Some("DeployBot"));
    assert!(posted_at(&rich_msg).is_some());
    assert!(read_time(Some(&json!("not-a-date"))).is_none());

    // Non-Teams webUrl is ignored for hosted images
    let untrusted_url_msg = json!({
        "webUrl": "https://evil.example/msg",
        "body": { "contentType": "html", "content": "<img src=\"https://graph.microsoft.com/x\" alt=\"x\"/>" }
    });
    let md_untrusted = to_markdown(&untrusted_url_msg, false);
    assert!(!md_untrusted.contains("evil.example"), "{md_untrusted}");

    Ok(())
}
