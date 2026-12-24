//! Somebody sends a test page to the chats of a project that is connected to none of them
//! (#17189): its result says, in the words the Dashboard knows, where to connect each. Once
//! Slack is connected, the page arrives there.

use crate::blocked_project_pages_pg::written;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::{Json, Router};
use chrono::Utc;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ManualClock, UnconfiguredAiDraftProvider,
    UnconfiguredTranscriptProvider,
};
use ou_domain_incidents::twilio::InMemoryTwilioAccounts;
use ou_domain_incidents::{build_router, on_their_way, LiveNotificationDispatcher};
use ou_notifications::slack::SlackClient;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "made-up-signing-secret-0123456789";

/// Ada, an owner of the project, signed in at its on-call API.
struct Ada {
    app: Router,
    session: String,
    project: Uuid,
}

/// A Slack that takes every message, and the messages it took.
async fn slack() -> TestResult<(SlackClient, UnboundedReceiver<Value>)> {
    let (taken, messages) = unbounded_channel();
    let app = Router::new().fallback(move |Json(message): Json<Value>| async move {
        let _ = taken.send(message);
        Json(json!({ "ok": true, "channel": "D1", "ts": "1.1" }))
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((SlackClient::new(address, false), messages))
}

impl Ada {
    fn signed_in(
        pool: &PgPool,
        slack: SlackClient,
        (project, user, team): (Uuid, Uuid, Uuid),
    ) -> TestResult<Self> {
        let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_global_permissions(
            user.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            user.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            vec![team.to_string()],
        );
        let session = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: Some("session-1".to_string()),
            is_master_admin: false,
            exp: None,
        })?;
        let dispatcher = LiveNotificationDispatcher::new(
            pool.clone(),
            None,
            Arc::new(InMemoryTwilioAccounts::new()),
            SECRET,
            None,
        )
        .with_slack_client(slack);
        let state = IncidentsDomainState::new(
            resolver,
            Arc::new(PgIncidentsStore::new(pool.clone())),
            Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
            Arc::new(UnconfiguredAiDraftProvider),
            Arc::new(UnconfiguredTranscriptProvider),
            Arc::new(dispatcher),
            SECRET.to_string(),
            Arc::new(ManualClock::new(Utc::now())),
            IncidentsSharedParts::in_process(),
        );
        Ok(Self {
            app: build_router(state),
            session,
            project,
        })
    }

    async fn asks(&self, method: &str, path: &str, body: Value) -> TestResult<Value> {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {}", self.session))
            .header("tenantid", self.project.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let answer = self.app.clone().oneshot(request).await?;
        let status = answer.status();
        let answer = answer.into_body().collect().await?.to_bytes();
        let answer = serde_json::from_slice(&answer)?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(answer)
    }
}

#[tokio::test]
async fn a_test_page_to_a_chat_that_is_not_connected_says_where_to_connect_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = json!({ "name": "Acme", "slug": "acme" });
    let project = written(&pool, "Project", project).await?;
    let ada = json!({ "name": "Ada", "email": "ada@example.com", "slug": "ada" });
    let ada = written(&pool, "User", ada).await?;
    let team = json!({ "projectId": project, "name": "Owners", "slug": "owners" });
    let team = written(&pool, "Team", team).await?;
    let member = json!({ "projectId": project, "teamId": team, "userId": ada, "hasAcceptedInvitation": true });
    written(&pool, "TeamMember", member).await?;
    let severity = json!({ "projectId": project, "name": "Critical", "slug": "critical", "color": "#dc2626", "order": 1 });
    let severity = written(&pool, "IncidentSeverity", severity).await?;
    for (table, account, column) in [
        ("UserSlack", "slackUserId", "userSlackId"),
        (
            "UserMicrosoftTeams",
            "microsoftTeamsUserId",
            "userMicrosoftTeamsId",
        ),
        ("UserMattermost", "mattermostUserId", "userMattermostId"),
    ] {
        let mut method = json!({ "projectId": project, "userId": ada, "isVerified": true });
        method[account] = json!("made-up-account");
        let mut rule = json!({
            "projectId": project, "userId": ada, "incidentSeverityId": severity,
            "ruleType": "When incident on-call policy is executed", "notifyAfterMinutes": 0,
        });
        rule[column] = json!(written(&pool, table, method).await?);
        written(&pool, "UserNotificationRule", rule).await?;
    }

    let (slack, mut messages) = slack().await?;
    let who = (project, ada, team);
    let ada_signed_in = Ada::signed_in(&pool, slack.clone(), who)?;
    let to_page = json!({ "userId": ada, "recordKind": "Incident", "severityId": severity });
    let page = ada_signed_in
        .asks("POST", "/on-call-test-page/page-person", to_page.clone())
        .await?;
    on_their_way::finish().await;
    let run = page["executionLogId"]
        .as_str()
        .ok_or("the test page's run")?;
    let result = format!("/on-call-test-page/result/{run}");
    let result = ada_signed_in.asks("GET", &result, Value::Null).await?;

    let sent = result["steps"][0]["deliveries"].as_array().into_iter();
    let mut sent: Vec<(&str, &str)> = sent
        .flatten()
        .filter_map(|one| Some((one["status"].as_str()?, one["statusMessage"].as_str()?)))
        .collect();
    sent.sort_unstable();
    assert_eq!(sent, [
        ("Failed", "This project is not connected to Mattermost. Please go to Project Settings and connect the account."),
        ("Failed", "This project is not connected to Microsoft Teams. Please go to Project Settings and connect the account."),
        ("Failed", "This project is not connected to Slack. Please go to Project Settings and connect the account."),
    ], "{result}");
    assert!(messages.try_recv().is_err());

    let connection = json!({
        "projectId": project, "workspaceType": "Slack", "authToken": "made-up-bot-token",
        "workspaceProjectId": "T1", "miscData": {},
    });
    written(&pool, "WorkspaceProjectAuthToken", connection).await?;
    // On a server that has not sent her one yet: one sends a person one in two minutes.
    Ada::signed_in(&pool, slack, who)?
        .asks("POST", "/on-call-test-page/page-person", to_page)
        .await?;
    on_their_way::finish().await;
    let message = messages.try_recv()?;
    let text = message["blocks"][0]["text"]["text"].as_str();
    let text = text.ok_or_else(|| format!("no text: {message}"))?;
    assert!(
        text.starts_with("🧪 *TEST page from OneUptime*\n"),
        "{text}"
    );
    Ok(())
}
