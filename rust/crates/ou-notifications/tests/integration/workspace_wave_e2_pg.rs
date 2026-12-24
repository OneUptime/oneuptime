//! Wave E2 live-Postgres + mock-HTTP integration tests covering edge branches in
//! `router/slack_handlers.rs`, `router/teams_handlers.rs`, and `router/workspace_common.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::{Body, Bytes};
use axum::extract::Path;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::chat_ai::{
    ChatAiAnswer, ChatAiAnswerer, ChatAiCitation, ChatAiOutcome, ChatAiRequest,
    SLACK_AI_FAILED_TEXT,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use ou_notifications::workspace_user_groups::teams::TeamsAppCredentials;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::router_support::{router, send, FakeProvider, Reply, TestResult};

const SLACK_SECRET: &str = "wave-e2-slack-signing-secret";
const BOT_APP_ID: &str = "00000000-0000-0000-0000-00000000e202";

fn slack_signature(
    secret: &str,
    timestamp: i64,
    body: &str,
) -> Result<String, hmac::digest::InvalidLength> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    Ok(format!("v0={}", hex::encode(mac.finalize().into_bytes())))
}

async fn signed_slack(
    app: &Router,
    path: &str,
    content_type: &str,
    body: &str,
    ts_offset: i64,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let ts = Utc::now().timestamp() + ts_offset;
    let sig = slack_signature(SLACK_SECRET, ts, body)?;
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", content_type)
        .header("x-slack-request-timestamp", ts.to_string())
        .header("x-slack-signature", sig)
        .body(Body::from(body.to_owned()))?;
    send(app, req).await
}

#[derive(Debug)]
struct StubChatAi {
    mode: Arc<AtomicUsize>,
    calls: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl ChatAiAnswerer for StubChatAi {
    async fn check_before_answering(&self, _project_id: Uuid) -> Option<String> {
        if self.mode.load(Ordering::SeqCst) == 0 {
            Some("AI answers are turned off for this project.".to_owned())
        } else {
            None
        }
    }

    async fn answer_question(&self, request: ChatAiRequest) -> ChatAiOutcome {
        self.calls.lock().push(request.question.clone());
        match self.mode.load(Ordering::SeqCst) {
            1 => ChatAiOutcome::Refused("Daily AI quota reached.".to_owned()),
            2 => ChatAiOutcome::Failed,
            _ => ChatAiOutcome::Answered(ChatAiAnswer {
                content_in_markdown: "Everything is operational.".to_owned(),
                citations: vec![ChatAiCitation {
                    label: "Incidents".to_owned(),
                    row_count: 1,
                }],
                stop_note_in_markdown: None,
            }),
        }
    }
}

struct SeededProject {
    project_id: Uuid,
    user_id: Uuid,
    incident_id: Uuid,
    alert_id: Uuid,
    suggestion_id: Uuid,
}

async fn seed_workspace_project(
    pool: &PgPool,
    slack_team_id: &str,
    slack_user_id: &str,
    teams_tenant_id: &str,
    teams_user_id: &str,
    teams_service_url: &str,
) -> Result<SeededProject, sqlx::Error> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let suggestion_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Wave E2 Project', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("e2-{}", project_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'E2 Owner', $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("e2-{}@example.test", user_id.simple()))
    .bind(format!("u-{}", user_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Owners', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{}", team_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;

    // Slack connection + user
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Slack', $3, 'xoxb-e2-proj', $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(slack_team_id)
    .bind(json!({"teamId": slack_team_id, "botUserId": "B_E2_BOT"}))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
           ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Slack', $4, 'xoxp-e2', '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(slack_user_id)
    .execute(pool)
    .await?;

    // Microsoft Teams connection + user
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'MicrosoftTeams', $3, 'graph-proj-tok', $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(teams_tenant_id)
    .bind(json!({"tenantId": teams_tenant_id, "serviceUrl": teams_service_url}))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
           ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'MicrosoftTeams', $4, 'teams-u-tok', '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(teams_user_id)
    .execute(pool)
    .await?;

    // Incident state (only Created, NO Acknowledged state -> exercises missing_state refusal!)
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Investigating', $3, '#ff0000', 1, TRUE, FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{}", inc_state_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev1', $3, '#ff0000', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt",
            "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages", "linkedAlertCount", "pauseMonitoring",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'API Down', $3, $4, $5, NOW(), FALSE, FALSE, 0, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(pool)
    .await?;

    // Alert with postUpdatesToWorkspaceChannels containing C_ALERT (for record_of_channel Alert branch!)
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Triggered', '#ff0000', 1, TRUE, FALSE, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', $3, '#ff0000', 1, NOW(), NOW(), 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .bind(format!("asev-{}", alert_sev_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert"
           ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId",
            "isOwnerNotifiedOfAlertCreation", "postUpdatesToWorkspaceChannels",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Disk Full Alert', $3, $4, FALSE, $5, NOW(), NOW(), 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .bind(json!([{"id": "C_ALERT", "name": "alerts", "workspaceType": "Slack"}]))
    .execute(pool)
    .await?;

    // AutoRemediationSuggestion for press_remediation_approval tests
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", "projectId", "suggestionType", "status", "executionMode", "autoResolveOnRecovery",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'RestartPod', 'PendingApproval', 'Manual', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(suggestion_id)
    .bind(project_id)
    .execute(pool)
    .await?;

    Ok(SeededProject {
        project_id,
        user_id,
        incident_id,
        alert_id,
        suggestion_id,
    })
}

#[tokio::test]
async fn slack_router_edge_cases_events_actions_commands_and_ai_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let seeded = seed_workspace_project(
        &pool,
        "T_E2",
        "U_CONN",
        "TENANT_E2",
        "AAD_U1",
        "http://127.0.0.1:9",
    )
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let slack_calls: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let history_mode = Arc::new(AtomicUsize::new(0));
    let mock_slack = Router::new()
        .route(
            "/response-fail",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
        )
        .route(
            "/{method}",
            any({
                let calls = Arc::clone(&slack_calls);
                let history_mode = Arc::clone(&history_mode);
                move |Path(method): Path<String>, body: axum::body::Bytes| {
                    let calls = Arc::clone(&calls);
                    let history_mode = Arc::clone(&history_mode);
                    async move {
                        let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
                        calls.lock().push((method.clone(), parsed));
                        match method.as_str() {
                            "conversations.history" => match history_mode.load(Ordering::SeqCst) {
                                1 => Json(json!({
                                    "ok": true,
                                    "messages": [{"ts": "1700.50", "text": "Disk filled up on db-1"}]
                                }))
                                .into_response(),
                                2 => Json(json!({
                                    "ok": true,
                                    "messages": [{"ts": "1700.51", "text": "   "}]
                                }))
                                .into_response(),
                                _ => Json(json!({"ok": false, "error": "channel_not_found"}))
                                    .into_response(),
                            },
                            "conversations.replies" => {
                                Json(json!({"ok": false, "error": "thread_not_found"}))
                                    .into_response()
                            }
                            "chat.postMessage" => {
                                Json(json!({"ok": true, "ts": "1700.99", "channel": "C1"}))
                                    .into_response()
                            }
                            "chat.delete" => Json(json!({"ok": true})).into_response(),
                            _ => Json(json!({"ok": true})).into_response(),
                        }
                    }
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_base = format!("http://{}", listener.local_addr()?);
    let _mock_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_slack).await;
    });

    // 1. Router WITHOUT chat_ai: unconnected command, unknown command, unconnected app_mention,
    //    unhandled event, malformed action payload, SwitchHomeProject selected_option, remediation & record move errors,
    //    reaction_added on Alert channel (create, duplicate, empty text), app_uninstalled edges.
    let state_no_ai = NotificationRouterState {
        slack_signing_secret: Some(SLACK_SECRET.to_owned()),
        slack_client: Some(Arc::new(SlackClient::new(&mock_base, false))),
        slack_bot_token: Some("xoxb-fallback".to_owned()),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app_no_ai = router(state_no_ai);

    // Slash command on unconnected workspace
    let r = signed_slack(
        &app_no_ai,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        "team_id=T_UNCONN&user_id=U1&command=%2Foneuptime&text=incidents",
        0,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r
        .text()
        .contains("not connected to a OneUptime project yet"));

    // Unknown slash command without chat_ai
    let r = signed_slack(
        &app_no_ai,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        "team_id=T_E2&user_id=U_CONN&command=%2Foneuptime&text=xyzzy",
        1,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("Unknown command `xyzzy`"));

    // Events: unhandled event type + unconnected app_mention without chat_ai
    let r = signed_slack(
        &app_no_ai,
        "/api/slack/events",
        "application/json",
        &json!({"type": "event_callback", "team_id": "T_E2", "event": {"type": "user_typing"}})
            .to_string(),
        2,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    let r = signed_slack(
        &app_no_ai,
        "/api/slack/events",
        "application/json",
        &json!({
            "type": "event_callback",
            "team_id": "T_E2",
            "event": {"type": "app_mention", "user": "U_STRANGER", "channel": "C1", "ts": "1700.1", "text": "<@B_E2_BOT> hi"}
        })
        .to_string(),
        3,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(slack_calls
        .lock()
        .iter()
        .any(|(m, body)| m == "chat.postMessage"
            && body["text"]
                .as_str()
                .is_some_and(|t| t.contains("connect your Slack account"))));

    // Reaction added on Alert channel: 1) creates AlertInternalNote, 2) duplicate skips via note_exists, 3) empty text skips
    history_mode.store(1, Ordering::SeqCst);
    for (idx, item_ts) in ["1700.50", "1700.50", "1700.51"].iter().enumerate() {
        if idx == 2 {
            history_mode.store(2, Ordering::SeqCst);
        }
        let r = signed_slack(
            &app_no_ai,
            "/api/slack/events",
            "application/json",
            &json!({
                "type": "event_callback",
                "team_id": "T_E2",
                "event": {
                    "type": "reaction_added",
                    "user": "U_CONN",
                    "reaction": "pushpin",
                    "item": {"type": "message", "channel": "C_ALERT", "ts": item_ts}
                }
            })
            .to_string(),
            4 + idx as i64,
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }
    let alert_note_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertInternalNote" WHERE "alertId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(seeded.alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        alert_note_count, 1,
        "AlertInternalNote must be created once and deduplicated"
    );

    // app_uninstalled with empty team_id (early return) and without data_store
    let r = signed_slack(
        &app_no_ai,
        "/api/slack/events",
        "application/json",
        &json!({"type": "event_callback", "event": {"type": "app_uninstalled"}}).to_string(),
        8,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    let app_no_db = router(NotificationRouterState {
        slack_signing_secret: Some(SLACK_SECRET.to_owned()),
        ..NotificationRouterState::default()
    });
    let r = signed_slack(
        &app_no_db,
        "/api/slack/events",
        "application/json",
        &json!({"type": "event_callback", "team_id": "T_E2", "event": {"type": "app_uninstalled"}})
            .to_string(),
        9,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // Actions: invalid body returns 200 ok:true
    let r = signed_slack(
        &app_no_ai,
        "/api/slack/actions",
        "application/x-www-form-urlencoded",
        "not_a_payload=1",
        10,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()?, json!({"ok": true}));

    // Actions: selected_option/value on SwitchHomeProject (unconnected user hits Err(refusal))
    let switch_payload = json!({
        "type": "block_actions",
        "team": {"id": "T_E2"},
        "user": {"id": "U_STRANGER"},
        "response_url": format!("{mock_base}/response-ok"),
        "actions": [{
            "action_id": "SwitchHomeProject",
            "selected_option": {"value": seeded.project_id.to_string()}
        }]
    });
    let r = signed_slack(
        &app_no_ai,
        "/api/slack/actions",
        "application/json",
        &switch_payload.to_string(),
        11,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // Actions: remediation approval edge cases + invalid record ID + missing incident state + playbook without handler
    let missing_id = Uuid::new_v4().to_string();
    let sugg_id = seeded.suggestion_id.to_string();
    let inc_id = seeded.incident_id.to_string();
    let action_cases = vec![
        ("T_E2", "U_CONN", "ViewApproveRemediation", "not-a-uuid"),
        (
            "T_UNCONN",
            "U_CONN",
            "ViewApproveRemediation",
            missing_id.as_str(),
        ),
        (
            "T_E2",
            "U_STRANGER",
            "ViewApproveRemediation",
            missing_id.as_str(),
        ),
        (
            "T_E2",
            "U_CONN",
            "ViewApproveRemediation",
            missing_id.as_str(),
        ),
        (
            "T_E2",
            "U_STRANGER",
            "ViewApproveRemediation",
            sugg_id.as_str(),
        ),
        ("T_E2", "U_CONN", "ViewApproveRemediation", sugg_id.as_str()),
        ("T_E2", "U_CONN", "AcknowledgeIncident", "bad-uuid"),
        ("T_E2", "U_CONN", "AcknowledgeIncident", inc_id.as_str()),
        ("T_E2", "U_CONN", "ApprovePlaybookAction", "bad-token"),
    ];
    for (idx, (team, user, action_id, val)) in action_cases.into_iter().enumerate() {
        let payload = json!({
            "type": "block_actions",
            "team": {"id": team},
            "user": {"id": user},
            "response_url": format!("{mock_base}/response-ok"),
            "actions": [{"action_id": action_id, "value": val}]
        });
        let r = signed_slack(
            &app_no_ai,
            "/api/slack/actions",
            "application/json",
            &payload.to_string(),
            20 + idx as i64,
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK, "action case {idx} ({action_id})");
    }

    // 2. Router WITH chat_ai: check_before_answering refusal, answer Refused, answer Failed,
    //    response_url failure warning, unconnected app_mention refusal, DM & thread history failure fallbacks!
    history_mode.store(0, Ordering::SeqCst);
    let ai_mode = Arc::new(AtomicUsize::new(0));
    let ai_calls = Arc::new(Mutex::new(Vec::new()));
    let state_ai = NotificationRouterState {
        slack_signing_secret: Some(SLACK_SECRET.to_owned()),
        slack_client: Some(Arc::new(SlackClient::new(&mock_base, false))),
        chat_ai: Some(Arc::new(StubChatAi {
            mode: Arc::clone(&ai_mode),
            calls: Arc::clone(&ai_calls),
        })),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app_ai = router(state_ai);

    // Mode 0: check_before_answering refuses inline
    let r = signed_slack(
        &app_ai,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        "team_id=T_E2&user_id=U_CONN&command=%2Foneuptime&text=ask+what+broke",
        40,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("AI answers are turned off"));

    // Mode 1: answer_question Refused inline
    ai_mode.store(1, Ordering::SeqCst);
    let r = signed_slack(
        &app_ai,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        "team_id=T_E2&user_id=U_CONN&command=%2Foneuptime&text=ask+quota",
        41,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("Daily AI quota reached"));

    // Mode 2: answer_question Failed inline
    ai_mode.store(2, Ordering::SeqCst);
    let r = signed_slack(
        &app_ai,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        "team_id=T_E2&user_id=U_CONN&command=%2Foneuptime&text=ask+fail",
        42,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains(SLACK_AI_FAILED_TEXT));

    // Mode 3: response_url points to /response-fail -> immediate ack, background post logs warn
    ai_mode.store(3, Ordering::SeqCst);
    let fail_url =
        url::form_urlencoded::byte_serialize(format!("{mock_base}/response-fail").as_bytes())
            .collect::<String>();
    let r = signed_slack(
        &app_ai,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        &format!(
            "team_id=T_E2&user_id=U_CONN&command=%2Foneuptime&text=ask+status&response_url={fail_url}"
        ),
        43,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // Events with chat_ai: unconnected app_mention (refusal posted to thread), DM history fail, thread replies fail
    let event_payloads = [
        json!({
            "type": "event_callback",
            "team_id": "T_E2",
            "event": {"type": "app_mention", "user": "U_STRANGER", "channel": "C1", "ts": "1701.1", "text": "<@B_E2_BOT> status?"}
        }),
        json!({
            "type": "event_callback",
            "team_id": "T_E2",
            "event": {"type": "message", "channel_type": "im", "user": "U_CONN", "channel": "D1", "ts": "1701.2", "text": "dm status?"}
        }),
        json!({
            "type": "event_callback",
            "team_id": "T_E2",
            "event": {"type": "app_mention", "user": "U_CONN", "channel": "C1", "thread_ts": "1700.10", "ts": "1701.3", "text": "<@B_E2_BOT> thread status?"}
        }),
    ];
    for (idx, payload) in event_payloads.iter().enumerate() {
        let r = signed_slack(
            &app_ai,
            "/api/slack/events",
            "application/json",
            &payload.to_string(),
            50 + idx as i64,
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }

    // Wait briefly for spawned Slack AI tasks to finish and assert they ran cleanly
    for _ in 0..200 {
        let ready = {
            let calls = ai_calls.lock();
            calls.iter().any(|q| q.contains("dm status?"))
                && calls.iter().any(|q| q.contains("thread status?"))
        };
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ai_calls.lock().iter().any(|q| q.contains("dm status?")));
    assert!(ai_calls.lock().iter().any(|q| q.contains("thread status?")));

    Ok(())
}

struct BotKeys {
    key_pair: RsaKeyPair,
    openid: FakeProvider,
    _jwks: FakeProvider,
}

async fn bot_keys() -> Result<BotKeys, Box<dyn std::error::Error>> {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let jwks = json!({
        "keys": [{
            "kid": "bot-key-e2",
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

fn bot_token(
    key_pair: &RsaKeyPair,
    audience: &str,
    service_url: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "bot-key-e2", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": audience,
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

async fn post_teams_activity(
    app: &Router,
    token: &str,
    activity: &Value,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {token}"))
        .body(Body::from(activity.to_string()))?;
    send(app, req).await
}

#[tokio::test]
async fn teams_router_edge_cases_actions_feedback_history_and_placeholder_fallback_pg() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mock_mode = Arc::new(AtomicUsize::new(0));
    let recorded: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let mock_teams = Router::new()
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post({
                let recorded = Arc::clone(&recorded);
                move || {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded
                            .lock()
                            .push(("POST".to_owned(), "oauth2/token".to_owned()));
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": "invalid_client"})),
                        )
                    }
                }
            }),
        )
        .route(
            "/v3/conversations/{conv}/activities",
            post({
                let mode = Arc::clone(&mock_mode);
                let recorded = Arc::clone(&recorded);
                move |Path(conv): Path<String>| {
                    let mode = Arc::clone(&mode);
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded.lock().push(("POST".to_owned(), conv));
                        if mode.load(Ordering::SeqCst) == 1 {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({"error": "send fail"})),
                            )
                                .into_response()
                        } else {
                            (StatusCode::CREATED, Json(json!({"id": "act-placeholder"})))
                                .into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/v3/conversations/{conv}/activities/{act}",
            any({
                let recorded = Arc::clone(&recorded);
                move |Path((conv, act)): Path<(String, String)>| {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded
                            .lock()
                            .push(("PUT".to_owned(), format!("{conv}/{act}")));
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": "update failed"})),
                        )
                    }
                }
            }),
        )
        .route(
            "/v1.0/{*rest}",
            any({
                let recorded = Arc::clone(&recorded);
                move |Path(rest): Path<String>| {
                    let recorded = Arc::clone(&recorded);
                    async move {
                        recorded.lock().push(("GRAPH".to_owned(), rest));
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({"error": {"code": "UnknownError"}})),
                        )
                    }
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let teams_base = format!("http://{}", listener.local_addr()?);
    let _srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_teams).await;
    });

    let _seeded = seed_workspace_project(
        &pool,
        "T_TEAMS_E2",
        "U_TEAMS_SL",
        "TENANT_TEAMS_E2",
        "AAD_TEAMS_U1",
        &teams_base,
    )
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let keys = bot_keys().await?;
    let token = bot_token(
        &keys.key_pair,
        BOT_APP_ID,
        "https://smba.trafficmanager.net/teams/",
    )?;

    let mut client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    client.sign_in_origin_override = Some(teams_base.clone());
    client.graph_origin_override = Some(teams_base.clone());
    client.retry_max_attempts = 0;

    // 1. State with failing teams_app token + NO teams_bot_token -> hits teams_reply_token Err + no bot token warn!
    let state_no_token = NotificationRouterState {
        teams_client: Some(Arc::new(client.clone())),
        teams_app: TeamsAppCredentials {
            client_id: Some("app-id".to_owned()),
            client_secret: Some("bad-secret".to_owned()),
            tenant_id: Some("bot-tenant".to_owned()),
        },
        bot_verifier: Some(Arc::new(BotFrameworkTokenVerifier::new(
            MicrosoftTeamsCloud::Commercial,
            BOT_APP_ID,
            Some(format!("{}/openid", keys.openid.base_url)),
        ))),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app_no_token = router(state_no_token);

    // Invoke adaptiveCard/action: missing record id on AddIncidentNote & unsupported action!
    let r = post_teams_activity(
        &app_no_token,
        &token,
        &json!({
            "type": "invoke",
            "name": "adaptiveCard/action",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {"tenant": {"id": "TENANT_TEAMS_E2"}},
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "conversation": {"id": "19:conv1"},
            "value": {"action": {"data": {"actionId": "AddIncidentNote", "actionValue": "not-a-uuid"}}}
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("missing incident id"));

    let r = post_teams_activity(
        &app_no_token,
        &token,
        &json!({
            "type": "invoke",
            "name": "adaptiveCard/action",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {"tenant": {"id": "TENANT_TEAMS_E2"}},
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "conversation": {"id": "19:conv1"},
            "value": {"action": {"data": {"actionId": "CompletelyUnknownAction"}}}
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("Unsupported action"));

    // Message button press with failing bot sign-in & no fallback teams_bot_token
    let r = post_teams_activity(
        &app_no_token,
        &token,
        &json!({
            "type": "message",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {"tenant": {"id": "TENANT_TEAMS_E2"}},
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "conversation": {"id": "19:conv1"},
            "value": {"actionId": "CompletelyUnknownAction"}
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // Invoke message/submitAction: 1) no reaction, 2) valid reaction with unset webhook
    let r = post_teams_activity(
        &app_no_token,
        &token,
        &json!({
            "type": "invoke",
            "name": "message/submitAction",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {"tenant": {"id": "TENANT_TEAMS_E2"}},
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "conversation": {"id": "19:conv1"},
            "value": {"actionName": "feedback", "actionValue": {}}
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    let r = post_teams_activity(
        &app_no_token,
        &token,
        &json!({
            "type": "invoke",
            "name": "message/submitAction",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {"tenant": {"id": "TENANT_TEAMS_E2"}},
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "conversation": {"id": "19:conv1"},
            "replyToId": "msg-1",
            "value": {"actionName": "feedback", "actionValue": {"reaction": "like", "feedback": "{\"feedbackText\":\"great\"}"}}
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // 2. State WITH teams_bot_token + chat_ai:
    //    - button press send_card error (mock_mode = 1)
    //    - personal chat AI question (Graph 1:1 chat history failure -> stateless fallback)
    //    - channel mention AI question (Graph thread history failure + placeholder PUT failure -> fallback POST!)
    let ai_mode = Arc::new(AtomicUsize::new(3));
    let ai_calls = Arc::new(Mutex::new(Vec::new()));
    let state_with_ai = NotificationRouterState {
        teams_client: Some(Arc::new(client)),
        teams_bot_token: Some("fallback-teams-bot-token".to_owned()),
        teams_app: TeamsAppCredentials {
            client_id: Some("app-id".to_owned()),
            client_secret: Some("bad-secret".to_owned()),
            tenant_id: Some("bot-tenant".to_owned()),
        },
        bot_verifier: Some(Arc::new(BotFrameworkTokenVerifier::new(
            MicrosoftTeamsCloud::Commercial,
            BOT_APP_ID,
            Some(format!("{}/openid", keys.openid.base_url)),
        ))),
        chat_ai: Some(Arc::new(StubChatAi {
            mode: Arc::clone(&ai_mode),
            calls: Arc::clone(&ai_calls),
        })),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app_ai = router(state_with_ai);

    // Failing send_card on button press
    mock_mode.store(1, Ordering::SeqCst);
    let r = post_teams_activity(
        &app_ai,
        &token,
        &json!({
            "type": "message",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {"tenant": {"id": "TENANT_TEAMS_E2"}},
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "conversation": {"id": "19:conv1"},
            "value": {"actionId": "CompletelyUnknownAction"}
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // Switch mock_mode back to 0 (POST succeeds, PUT fails -> triggers placeholder fallback POST!)
    mock_mode.store(0, Ordering::SeqCst);

    // Personal chat AI question (Graph chat_messages_raw returns 500 -> stateless fallback)
    let r = post_teams_activity(
        &app_ai,
        &token,
        &json!({
            "type": "message",
            "id": "m-personal-1",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {"tenant": {"id": "TENANT_TEAMS_E2"}},
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "recipient": {"id": "bot-1", "name": "OneUptime"},
            "conversation": {"id": "19:personal-chat", "conversationType": "personal"},
            "text": "personal status?"
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    // Channel mention AI question (Graph channel_thread_messages_raw returns 500 + PUT fails -> fallback POST)
    let r = post_teams_activity(
        &app_ai,
        &token,
        &json!({
            "type": "message",
            "id": "m-chan-2",
            "channelId": "msteams",
            "serviceUrl": teams_base,
            "channelData": {
                "tenant": {"id": "TENANT_TEAMS_E2"},
                "team": {"id": "team-g-1"},
                "channel": {"id": "19:chan-g-1@thread.tacv2"}
            },
            "from": {"aadObjectId": "AAD_TEAMS_U1"},
            "recipient": {"id": "bot-1", "name": "OneUptime"},
            "conversation": {"id": "19:chan-g-1@thread.tacv2;messageid=1700123", "conversationType": "channel"},
            "entities": [{"type": "mention", "mentioned": {"id": "bot-1", "name": "OneUptime"}, "text": "<at>OneUptime</at>"}],
            "text": "<at>OneUptime</at> channel status?"
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);

    assert!(ai_calls
        .lock()
        .iter()
        .any(|q| q.contains("personal status?")));
    assert!(ai_calls
        .lock()
        .iter()
        .any(|q| q.contains("channel status?")));
    assert!(
        recorded.lock().iter().any(|(m, _)| m == "PUT"),
        "expected Teams placeholder update attempt followed by fallback send"
    );
    assert!(
        recorded
            .lock()
            .iter()
            .any(|(m, p)| m == "GRAPH" && p.contains("chats/")),
        "expected Graph 1:1 chat history attempt"
    );
    assert!(
        recorded
            .lock()
            .iter()
            .any(|(m, p)| m == "GRAPH" && p.contains("teams/")),
        "expected Graph channel thread history attempt"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t3_17_legacy_action_ids_public_note_approval_and_slack_page_incident_modals(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let recorded_slack: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let mock_slack = Router::new().route(
        "/{method}",
        post({
            let recorded = Arc::clone(&recorded_slack);
            move |Path(method): Path<String>, body: Bytes| {
                let recorded = Arc::clone(&recorded);
                async move {
                    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    recorded.lock().push((method, parsed));
                    Json(json!({ "ok": true }))
                }
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let slack_base = format!("http://{}", listener.local_addr()?);
    let _srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_slack).await;
    });

    let seeded = seed_workspace_project(
        &pool,
        "T_A4_17",
        "U_A4_APPROVER",
        "TENANT_A4_17",
        "AAD_A4_APPROVER",
        "http://127.0.0.1:1",
    )
    .await?;
    let project_id = seeded.project_id;
    let approver_id = seeded.user_id;
    let author_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, email, name, slug, version) VALUES ($1, $2, 'Author', $3, 1)"#,
    )
    .bind(author_id)
    .bind(format!("author-{author_id}@example.test"))
    .bind(format!("author-{}", author_id.simple()))
    .execute(&pool)
    .await?;

    // Seed Incident, IncidentState, IncidentSeverity, OnCallDutyPolicy, ScheduledMaintenance,
    // PublicNoteApprovalStep, and a WaitingForApproval IncidentPublicNote.
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let sm_sched_id = Uuid::new_v4();
    let sm_ongoing_id = Uuid::new_v4();
    let sm_ended_id = Uuid::new_v4();
    let sm_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let step_id = Uuid::new_v4();
    let note_id = Uuid::new_v4();
    let submitted_at = "2026-12-23T01:00:00.000Z";
    let note_text = "We are investigating checkout errors.";

    sqlx::query(
        r#"INSERT INTO "IncidentState" (_id, "projectId", name, slug, color, "order", "isCreatedState", version)
           VALUES ($1, $2, 'Investigating', $3, '#f59e0b', 1, TRUE, 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("inv-{inc_state_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (_id, "projectId", name, slug, color, "order", version)
           VALUES ($1, $2, 'Critical', $3, '#ef4444', 1, 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("crit-{inc_sev_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (_id, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", version)
           VALUES ($1, $2, 'Checkout outage', $3, $4, $5, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" (_id, "projectId", name, slug, color, "order", "isScheduledState", "isOngoingState", "isEndedState", version)
           VALUES
               ($1, $4, 'Scheduled', $5, '#3b82f6', 1, TRUE, FALSE, FALSE, 1),
               ($2, $4, 'Ongoing', $6, '#f59e0b', 2, FALSE, TRUE, FALSE, 1),
               ($3, $4, 'Ended', $7, '#10b981', 3, FALSE, FALSE, TRUE, 1)"#,
    )
    .bind(sm_sched_id)
    .bind(sm_ongoing_id)
    .bind(sm_ended_id)
    .bind(project_id)
    .bind(format!("sch-{sm_sched_id}"))
    .bind(format!("ong-{sm_ongoing_id}"))
    .bind(format!("end-{sm_ended_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" (_id, "projectId", title, slug, "startsAt", "endsAt", "currentScheduledMaintenanceStateId", version)
           VALUES ($1, $2, 'DB Upgrade', $3, NOW(), NOW() + INTERVAL '1 hour', $4, 1)"#,
    )
    .bind(sm_id)
    .bind(project_id)
    .bind(format!("sm-{}", sm_id.simple()))
    .bind(sm_sched_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" (_id, "projectId", name, slug, version)
           VALUES ($1, $2, 'Checkout On-Call', $3, 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("chk-{policy_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStep" (_id, "projectId", "eventType", name, "order", version)
           VALUES ($1, $2, 'Incident', 'Comms', 1, 1)"#,
    )
    .bind(step_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PublicNoteApprovalStepUser" ("publicNoteApprovalStepId", "userId")
           VALUES ($1, $2)"#,
    )
    .bind(step_id)
    .bind(approver_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" (
               _id, "projectId", "incidentId", note, "postedAt", "isPublished",
               "approvalStatus", approval, "createdByUserId", version
           ) VALUES ($1, $2, $3, $4, NOW(), FALSE, 'WaitingForApproval', $5, $6, 1)"#,
    )
    .bind(note_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(note_text)
    .bind(json!({
        "submittedAt": submitted_at,
        "submittedByUserId": author_id.to_string(),
        "isEdit": false,
        "approvals": []
    }))
    .bind(author_id)
    .execute(&pool)
    .await?;

    let signing_key = "a4-t3-17-signing-key";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let state = NotificationRouterState {
        slack_signing_secret: Some(SLACK_SECRET.to_owned()),
        slack_client: Some(Arc::new(SlackClient::new(&slack_base, false))),
        token_signing_key: Some(signing_key.to_owned()),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app = router(state);

    // 1. Legacy action ID `MarkScheduledMaintenanceAsOngoing` moves maintenance state!
    let ongoing_payload = json!({
        "type": "block_actions",
        "team": { "id": "T_A4_17" },
        "user": { "id": "U_A4_APPROVER" },
        "actions": [{ "action_id": "MarkScheduledMaintenanceAsOngoing", "value": sm_id.to_string() }]
    })
    .to_string();
    let r = signed_slack(
        &app,
        "/api/slack/actions",
        "application/json",
        &ongoing_payload,
        101,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("Ongoing"), "got {}", r.text());

    // 2. Legacy action ID `ViewAddIncidentNote` opens the note modal via `views.open`!
    let note_payload = json!({
        "type": "block_actions",
        "team": { "id": "T_A4_17" },
        "user": { "id": "U_A4_APPROVER" },
        "trigger_id": "trig-note-1",
        "actions": [{ "action_id": "ViewAddIncidentNote", "value": inc_id.to_string() }]
    })
    .to_string();
    let r = signed_slack(
        &app,
        "/api/slack/actions",
        "application/json",
        &note_payload,
        102,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        recorded_slack
            .lock()
            .iter()
            .any(|(m, b)| m == "views.open" && b["trigger_id"] == "trig-note-1"),
        "expected ViewAddIncidentNote to call views.open"
    );

    // 3. `ApprovePublicNote` verifies signed value & approves/publishes the waiting public note!
    let signed_pna = ou_notifications::public_note_approval::encode_public_note_approval_value(
        &ou_notifications::public_note_approval::PublicNoteApprovalValue {
            kind: ou_notifications::public_note_approval::PublicNoteKind::Incident,
            project_id,
            record_id: inc_id,
            note_id,
            submitted_at: submitted_at.to_owned(),
            step_id: step_id.to_string(),
            is_final: true,
            is_edit: false,
            text_digest: ou_notifications::public_note_approval::public_note_text_digest(note_text),
        },
        signing_key,
    );
    let approve_payload = json!({
        "type": "block_actions",
        "team": { "id": "T_A4_17" },
        "user": { "id": "U_A4_APPROVER" },
        "actions": [{ "action_id": "ApprovePublicNote", "value": signed_pna }]
    })
    .to_string();
    let r = signed_slack(
        &app,
        "/api/slack/actions",
        "application/json",
        &approve_payload,
        103,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("approved"), "got {}", r.text());
    let (published, app_status): (bool, String) = sqlx::query_as(
        r#"SELECT "isPublished", "approvalStatus" FROM "IncidentPublicNote" WHERE _id = $1"#,
    )
    .bind(note_id)
    .fetch_one(&pool)
    .await?;
    assert!(published);
    assert_eq!(app_status, "Approved");
    // Pressed again it decides nothing, and Notification Logs name the press that did (#17478).
    let r = signed_slack(
        &app,
        "/api/slack/actions",
        "application/json",
        &approve_payload,
        113,
    )
    .await?;
    assert!(r.text().contains("already approved"), "got {}", r.text());
    // Sent for approval once more, it is rejected with the form.
    sqlx::query(
        r#"UPDATE "IncidentPublicNote"
           SET "isPublished" = FALSE, "approvalStatus" = 'WaitingForApproval', approval = $2
           WHERE _id = $1"#,
    )
    .bind(note_id)
    .bind(json!({
        "submittedAt": submitted_at,
        "submittedByUserId": author_id.to_string(),
        "isEdit": false,
        "approvals": []
    }))
    .execute(&pool)
    .await?;
    let reject_payload = json!({
        "type": "view_submission",
        "team": { "id": "T_A4_17" },
        "user": { "id": "U_A4_APPROVER" },
        "view": {
            "callback_id": "SubmitRejectPublicNote",
            "private_metadata": signed_pna,
            "state": { "values": { "reason": { "reason": { "value": "Name the region." } } } }
        }
    })
    .to_string();
    let r = signed_slack(
        &app,
        "/api/slack/actions",
        "application/json",
        &reject_payload,
        114,
    )
    .await?;
    assert!(r.text().contains("You rejected"), "got {}", r.text());
    let pressed: Vec<(String, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "message", "userId", COALESCE("incidentId", "scheduledMaintenanceId")
           FROM "WorkspaceNotificationLog" WHERE "actionType" = 'ButtonPressed'
           ORDER BY "createdAt""#,
    )
    .fetch_all(&pool)
    .await?;
    let by_approver = |button: &str, record: Uuid| {
        let message = format!("User pressed button: {button}");
        (message, Some(approver_id), Some(record))
    };
    assert_eq!(
        pressed,
        [
            by_approver("mark_scheduled_maintenance_as_ongoing", sm_id),
            by_approver("approve_public_note", inc_id),
            by_approver("reject_public_note", inc_id),
        ]
    );

    // 4. `/oneuptime declare Checkout down` with trigger_id opens Declare Incident modal!
    let r = signed_slack(
        &app,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        "team_id=T_A4_17&user_id=U_A4_APPROVER&command=%2Foneuptime&text=declare+Checkout+down&trigger_id=trig-inc-1",
        104,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        recorded_slack.lock().iter().any(|(m, b)| {
            m == "views.open"
                && b["trigger_id"] == "trig-inc-1"
                && b["view"]["callback_id"] == "SubmitNewIncident"
        }),
        "expected /oneuptime declare to open SubmitNewIncident modal"
    );

    // 5. `/oneuptime page Checkout` with trigger_id opens Page Someone modal!
    let r = signed_slack(
        &app,
        "/api/slack/command",
        "application/x-www-form-urlencoded",
        "team_id=T_A4_17&user_id=U_A4_APPROVER&command=%2Foneuptime&text=page+Checkout&trigger_id=trig-page-1",
        105,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(
        recorded_slack.lock().iter().any(|(m, b)| {
            m == "views.open"
                && b["trigger_id"] == "trig-page-1"
                && b["view"]["callback_id"] == "SubmitPageSomeone"
        }),
        "expected /oneuptime page to open SubmitPageSomeone modal"
    );

    // 6. Submitting `SubmitNewIncident` creates an Incident in PostgreSQL!
    let submit_inc_payload = json!({
        "type": "view_submission",
        "team": { "id": "T_A4_17" },
        "user": { "id": "U_A4_APPROVER" },
        "view": {
            "callback_id": "SubmitNewIncident",
            "private_metadata": project_id.to_string(),
            "state": {
                "values": {
                    "incidentTitle": { "incidentTitle": { "value": "Payments failing" } },
                    "incidentDescription": { "incidentDescription": { "value": "500s on /pay" } },
                    "incidentSeverity": { "incidentSeverity": { "selected_option": { "value": inc_sev_id.to_string() } } }
                }
            }
        }
    })
    .to_string();
    let r = signed_slack(
        &app,
        "/api/slack/actions",
        "application/json",
        &submit_inc_payload,
        106,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    let created_inc_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "Incident" WHERE "projectId" = $1 AND title = 'Payments failing'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_inc_count, 1);

    // 7. Submitting `SubmitPageSomeone` creates an OnCallDutyPolicyExecutionLog!
    let submit_page_payload = json!({
        "type": "view_submission",
        "team": { "id": "T_A4_17" },
        "user": { "id": "U_A4_APPROVER" },
        "view": {
            "callback_id": "SubmitPageSomeone",
            "private_metadata": project_id.to_string(),
            "state": {
                "values": {
                    "pageTargets": { "pageTargets": { "selected_option": { "value": policy_id.to_string(), "text": { "text": "Checkout On-Call" } } } },
                    "pageMessage": { "pageMessage": { "value": "Need immediate help" } }
                }
            }
        }
    })
    .to_string();
    let r = signed_slack(
        &app,
        "/api/slack/actions",
        "application/json",
        &submit_page_payload,
        107,
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    let page_log_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "OnCallDutyPolicyExecutionLog" WHERE "projectId" = $1 AND "onCallDutyPolicyId" = $2"#,
    )
    .bind(project_id)
    .bind(policy_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(page_log_count, 1);

    Ok(())
}
