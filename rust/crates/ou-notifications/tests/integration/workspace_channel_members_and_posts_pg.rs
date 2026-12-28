//! Integration coverage for `workspace_channel_members`, `workspace_posted_messages`,
//! `workspace_channel_posts`, `record_channels::rule_test`, and `record_channels::video_calls`
//! against live PostgreSQL and local Slack/Teams/Mattermost/Matrix mock HTTP servers.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_cache::LocalCacheBackend;
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceType,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_markdown::FeedMarkdown;
use ou_model_hooks::DashboardUrl;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::{
    BotPostResponse, ChannelPostError, PostedThread, WorkspaceBotPosts,
};
use ou_notifications::workspace_channel_members::{
    channels_to_json, feed_markdown, noun_of, read_channels, slack_channel_label, AddAnswer,
    AddError, AddOutcome, AddResult, ChannelMembers, ChannelPerson, ChannelRecord, ChannelState,
    RecordChannel, StoredChannel, ViewerStatus, ADD_MAX_PEOPLE,
};
use ou_notifications::workspace_channel_posts::{
    as_sentences, ChannelResult, NoTeam, SEND_FAILED_REASON,
};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_posted_messages::forget_logged_text;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_notifications::{test_rule, RuleTestError};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT_ID: &str = "11111111-2222-4333-8444-555555555555";
const TEAMS_TEAM_ID: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const MM_TEAM_ID: &str = "mmteam11111111111111111111";
const MM_CHAN_ID: &str = "mmchan11111111111111111111";
const MM_CHAN_ARCHIVED: &str = "mmchan22222222222222222222";
const MM_CHAN_404: &str = "mmchan33333333333333333333";
const MM_CHAN_500: &str = "mmchan44444444444444444444";
const MM_USER_ALICE: &str = "mmuser11111111111111111111";
const MM_USER_BOB: &str = "mmuser22222222222222222222";
const MM_USER_OUTSIDE: &str = "mmuser33333333333333333333";
const MM_BOT_ID: &str = "mmbot111111111111111111111";

#[derive(Debug, Default)]
struct MockServerState {
    calls: Vec<(String, String, Value)>,
    slack_name_taken_once: bool,
    teams_graph_teams: Vec<Value>,
    teams_graph_fail: bool,
    slack_delete_fail: bool,
    teams_delete_fail: bool,
}

type SharedMock = Arc<Mutex<MockServerState>>;

async fn mock_handler(
    State(shared): State<SharedMock>,
    method: Method,
    uri: Uri,
    _headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8_lossy()
        .to_string();
    let query = uri.query().unwrap_or_default().to_string();
    let parsed_body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect(),
        )
    });

    let mut st = shared.lock();
    st.calls
        .push((method.to_string(), path.clone(), parsed_body.clone()));

    let ok = |v: Value| (StatusCode::OK, Json(v)).into_response();

    match (method.as_str(), path.as_str()) {
        // ---- Slack ----
        ("POST", "/api/conversations.info") => {
            let ch = parsed_body["channel"].as_str().unwrap_or("");
            match ch {
                "C_OK" => ok(json!({
                    "ok": true,
                    "channel": { "id": "C_OK", "name": "inc-1", "is_private": true, "is_archived": false }
                })),
                "C_ARCH" => ok(json!({
                    "ok": true,
                    "channel": { "id": "C_ARCH", "name": "inc-arch", "is_private": false, "is_archived": true }
                })),
                "C_GONE" => ok(json!({ "ok": false, "error": "channel_not_found" })),
                "C_AUTH" => ok(json!({ "ok": false, "error": "invalid_auth" })),
                "C_DOWN" => (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))).into_response(),
                "C_PUB_NOT_IN" => ok(json!({
                    "ok": true,
                    "channel": { "id": "C_PUB_NOT_IN", "name": "inc-pub", "is_private": false, "is_archived": false }
                })),
                _ => ok(json!({
                    "ok": true,
                    "channel": { "id": ch, "name": "inc-gen", "is_private": false, "is_archived": false }
                })),
            }
        }
        ("POST", "/api/conversations.members") => {
            let ch = parsed_body["channel"].as_str().unwrap_or("");
            match ch {
                "C_OK" => ok(json!({
                    "ok": true,
                    "members": ["U_ALICE", "USLACKBOT", "U_BOT", "U_UNKNOWN"]
                })),
                "C_ARCH" => ok(json!({ "ok": true, "members": ["U_ALICE"] })),
                _ => ok(json!({ "ok": true, "members": ["U_ALICE"] })),
            }
        }
        ("POST", "/api/users.info") => {
            let u = parsed_body["user"].as_str().unwrap_or("");
            match u {
                "U_BOT" => ok(json!({
                    "ok": true,
                    "user": { "id": "U_BOT", "is_bot": true, "name": "bot" }
                })),
                "U_UNKNOWN" => ok(json!({
                    "ok": true,
                    "user": {
                        "id": "U_UNKNOWN",
                        "is_bot": false,
                        "real_name": "External Person",
                        "profile": { "display_name": "Ext Display" }
                    }
                })),
                _ => ok(json!({
                    "ok": true,
                    "user": { "id": u, "is_bot": false, "name": u }
                })),
            }
        }
        ("POST", "/api/users.lookupByEmail") => {
            let email = parsed_body["email"].as_str().unwrap_or("");
            match email {
                "bob@acme.test" => ok(json!({ "ok": true, "user": { "id": "U_BOB" } })),
                "guest@acme.test" => {
                    ok(json!({ "ok": true, "user": { "id": "U_GUEST", "is_restricted": true } }))
                }
                "retry@acme.test" => ok(json!({ "ok": true, "user": { "id": "U_RETRY" } })),
                "refused@acme.test" => ok(json!({ "ok": true, "user": { "id": "U_REFUSED" } })),
                _ => ok(json!({ "ok": false, "error": "users_not_found" })),
            }
        }
        ("POST", "/api/conversations.invite") => {
            let users = parsed_body["users"].as_str().unwrap_or("");
            let ch = parsed_body["channel"].as_str().unwrap_or("");
            if ch == "C_PUB_NOT_IN" && users == "U_BOB" {
                return ok(json!({ "ok": false, "error": "not_in_channel" }));
            }
            match users {
                "U_ALICE" => ok(json!({ "ok": false, "error": "already_in_channel" })),
                "U_GUEST" => ok(json!({ "ok": false, "error": "user_is_restricted" })),
                "U_RETRY" => ok(json!({ "ok": false, "error": "ratelimited" })),
                "U_REFUSED" => ok(json!({ "ok": false, "error": "cant_invite" })),
                _ => ok(json!({ "ok": true })),
            }
        }
        ("POST", "/api/conversations.join") => ok(json!({ "ok": true })),
        ("POST", "/api/conversations.create") => {
            if st.slack_name_taken_once {
                st.slack_name_taken_once = false;
                return ok(json!({ "ok": false, "error": "name_taken" }));
            }
            let name = parsed_body["name"].as_str().unwrap_or("chan");
            ok(json!({ "ok": true, "channel": { "id": "C_CREATED_1", "name": name } }))
        }
        ("POST", "/api/conversations.list") => ok(json!({
            "ok": true,
            "channels": [
                { "id": "COPS00001", "name": "ops", "is_member": true },
                { "id": "CHUDDLE01", "name": "war-room", "is_member": true }
            ]
        })),
        ("POST", "/api/chat.postMessage") => ok(json!({
            "ok": true,
            "channel": parsed_body["channel"],
            "ts": "1700000000.000100"
        })),
        ("POST", "/api/chat.delete") => {
            if st.slack_delete_fail {
                ok(json!({ "ok": false, "error": "cant_delete_message" }))
            } else {
                ok(json!({ "ok": true }))
            }
        }

        // ---- Microsoft Teams / Entra / Graph / Bot Connector ----
        ("POST", p) if p.ends_with("/oauth2/v2.0/token") => {
            ok(json!({ "access_token": "teams-tok", "expires_in": 3600 }))
        }
        ("GET", "/v1.0/teams") => {
            if st.teams_graph_fail {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "error": { "code": "InternalServerError", "message": "boom" } })),
                )
                    .into_response();
            }
            ok(json!({ "value": st.teams_graph_teams }))
        }
        ("GET", p) if p.starts_with("/v1.0/teams/") && p.contains("/channels/") => ok(json!({
            "id": "19:chan@thread.tacv2",
            "displayName": "Incidents",
            "membershipType": "standard",
            "webUrl": "https://teams.microsoft.com/l/channel/19%3Achan"
        })),
        ("GET", p) if p.starts_with("/v1.0/teams/") && p.ends_with("/channels") => ok(json!({
            "value": [{ "id": "19:chan@thread.tacv2", "displayName": "General" }]
        })),
        ("POST", p) if p.contains("/v3/conversations/") && p.ends_with("/activities") => {
            (StatusCode::CREATED, Json(json!({ "id": "act-1" }))).into_response()
        }
        ("DELETE", p) if p.contains("/v3/conversations/") && p.contains("/activities/") => {
            if st.teams_delete_fail {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": { "code": "Forbidden", "message": "denied" } })),
                )
                    .into_response()
            } else {
                StatusCode::OK.into_response()
            }
        }

        // ---- Mattermost ----
        ("GET", p) if p == format!("/api/v4/channels/{MM_CHAN_ID}") => ok(json!({
            "id": MM_CHAN_ID,
            "team_id": MM_TEAM_ID,
            "name": "inc-mm",
            "display_name": "Incident MM",
            "type": "P",
            "delete_at": 0
        })),
        ("GET", p) if p == format!("/api/v4/channels/{MM_CHAN_ARCHIVED}") => ok(json!({
            "id": MM_CHAN_ARCHIVED,
            "team_id": MM_TEAM_ID,
            "name": "inc-mm-arch",
            "display_name": "Archived MM",
            "type": "O",
            "delete_at": 1700000000000_i64
        })),
        ("GET", p) if p == format!("/api/v4/channels/{MM_CHAN_404}") => (
            StatusCode::NOT_FOUND,
            Json(
                json!({ "id": "store.sql_channel.get.existing.app_error", "message": "not found" }),
            ),
        )
            .into_response(),
        ("GET", p) if p == format!("/api/v4/channels/{MM_CHAN_500}") => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "message": "server error" })),
        )
            .into_response(),
        ("GET", "/api/v4/users") => {
            if query.contains("page=0") {
                ok(json!([
                    { "id": MM_USER_ALICE, "username": "alice", "first_name": "Alice", "last_name": "Admin", "is_bot": false },
                    { "id": MM_BOT_ID, "username": "oneuptime-bot", "is_bot": true },
                    { "id": "mmext111111111111111111111", "username": "extuser", "first_name": "", "last_name": "", "is_bot": false }
                ]))
            } else {
                ok(json!([]))
            }
        }
        ("GET", p) if p.starts_with("/api/v4/users/email/") => {
            if p.contains("bob@acme.test") {
                ok(json!({ "id": MM_USER_BOB, "username": "bob" }))
            } else if p.contains("outside@acme.test") {
                ok(json!({ "id": MM_USER_OUTSIDE, "username": "outside" }))
            } else {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "id": "store.sql_user.missing_account.const", "message": "not found" })),
                )
                    .into_response()
            }
        }
        ("POST", p) if p == format!("/api/v4/channels/{MM_CHAN_ID}/members") => {
            let uid = parsed_body["user_id"].as_str().unwrap_or("");
            if uid == MM_USER_OUTSIDE {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "id": "api.channel.add_user.team.get_member.missing.app_error", "message": "User is not a member of the team" })),
                )
                    .into_response();
            }
            (
                StatusCode::CREATED,
                Json(json!({ "channel_id": MM_CHAN_ID, "user_id": uid })),
            )
                .into_response()
        }
        ("DELETE", p) if p.starts_with("/api/v4/posts/") => {
            if p.ends_with("post-404") {
                (StatusCode::NOT_FOUND, Json(json!({ "message": "gone" }))).into_response()
            } else if p.ends_with("post-500") {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "message": "mm delete boom" })),
                )
                    .into_response()
            } else {
                ok(json!({ "status": "OK" }))
            }
        }

        // ---- Matrix ----
        ("GET", p) if p.contains("/_matrix/client/v3/rooms/") && p.ends_with("/joined_members") => {
            if p.contains("gone") {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "errcode": "M_FORBIDDEN", "error": "not in room" })),
                )
                    .into_response();
            }
            if p.contains("unauth") {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "errcode": "M_UNKNOWN_TOKEN", "error": "bad token" })),
                )
                    .into_response();
            }
            if p.contains("down") {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "errcode": "M_UNKNOWN", "error": "boom" })),
                )
                    .into_response();
            }
            ok(json!({
                "joined": {
                    "@alice:matrix.test": { "display_name": "Alice Matrix" },
                    "@bot:matrix.test": { "display_name": "OneUptime Bot" },
                    "@stranger:matrix.test": { "display_name": "Stranger" }
                }
            }))
        }
        ("GET", p) if p.contains("/_matrix/client/v3/rooms/") && p.contains("/state/") => {
            if p.ends_with("m.room.join_rules") {
                ok(json!({ "join_rule": "invite" }))
            } else {
                ok(json!({ "name": "Inc Matrix" }))
            }
        }
        ("POST", p) if p.contains("/_matrix/client/v3/rooms/") && p.ends_with("/invite") => {
            let uid = parsed_body["user_id"].as_str().unwrap_or("");
            if uid == "@alice:matrix.test" {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "errcode": "M_FORBIDDEN", "error": "is already in the room" })),
                )
                    .into_response()
            } else if uid == "@retry:matrix.test" {
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({ "errcode": "M_LIMIT_EXCEEDED", "error": "slow down" })),
                )
                    .into_response()
            } else {
                ok(json!({}))
            }
        }
        ("PUT", p) if p.contains("/_matrix/client/v3/rooms/") && p.contains("/redact/") => {
            if p.contains("ev-404") {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "errcode": "M_NOT_FOUND", "error": "gone" })),
                )
                    .into_response()
            } else if p.contains("ev-500") {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "errcode": "M_UNKNOWN", "error": "matrix boom" })),
                )
                    .into_response()
            } else {
                ok(json!({ "event_id": "$redact1" }))
            }
        }

        _ => ok(json!({ "ok": true })),
    }
}

async fn start_mock() -> TestResult<(String, SharedMock, tokio::task::JoinHandle<()>)> {
    let shared: SharedMock = Arc::new(Mutex::new(MockServerState::default()));
    let app = Router::new()
        .fallback(mock_handler)
        .with_state(Arc::clone(&shared));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((origin, shared, task))
}

fn build_posts(pool: &PgPool, origin: &str, with_teams_app: bool) -> WorkspaceBotPosts {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(origin.to_string());
    teams_client.graph_origin_override = Some(origin.to_string());
    teams_client.retry_base_delay = Duration::from_millis(1);
    teams_client.retry_max_delay = Duration::from_millis(5);
    let mut posts = WorkspaceBotPosts::new(pool.clone(), service)
        .with_slack_client(SlackClient::new(format!("{origin}/api/"), false))
        .with_teams_client(teams_client)
        .with_ssrf_policy(ssrf);
    if with_teams_app {
        posts = posts.with_teams_app(TeamsAppCredentials {
            client_id: Some("teams-app-cid".to_string()),
            client_secret: Some("teams-app-sec".to_string()),
            tenant_id: Some(TENANT_ID.to_string()),
        });
    }
    posts
}

async fn seed_project_and_user(pool: &PgPool, name: &str, email: &str) -> TestResult<(Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("p-{}", project_id.simple()))
    .execute(pool)
    .await?;
    seed_user(pool, user_id, name, email).await?;
    Ok((project_id, user_id))
}

async fn seed_user(pool: &PgPool, user_id: Uuid, name: &str, email: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug") VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(user_id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", user_id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn add_member_to_team(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_workspace_auth(
    pool: &PgPool,
    project_id: Uuid,
    workspace_type: &str,
    workspace_project_id: &str,
    auth_token: &str,
    misc_data: Value,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "version", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdByActorType")
           VALUES ($1, 1, $2, $3, $4, $5, $6, 'System')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(workspace_type)
    .bind(workspace_project_id)
    .bind(auth_token)
    .bind(misc_data)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_user_workspace_link(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    workspace_type: &str,
    workspace_user_id: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
           ("_id", "version", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData")
           VALUES ($1, 1, $2, $3, $4, $5, '', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(workspace_type)
    .bind(workspace_user_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_incident(pool: &PgPool, project_id: Uuid) -> TestResult<Uuid> {
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', $3, '#ff0000', 1, true)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("st-{}", state_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .bind(format!("sev-{}", sev_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'DB Outage', $3, $4, $5, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .bind(state_id)
    .bind(sev_id)
    .execute(pool)
    .await?;
    Ok(inc_id)
}

#[test]
fn channel_members_and_channel_posts_json_and_formatting_helpers() {
    // ChannelState / ViewerStatus / AddOutcome string contracts + JSON encoding.
    assert_eq!(ChannelState::Members.as_str(), "members");
    assert_eq!(ChannelState::Archived.as_str(), "archived");
    assert_eq!(ChannelState::Unreachable.as_str(), "unreachable");
    assert_eq!(ChannelState::NotConnected.as_str(), "not-connected");
    assert_eq!(
        ChannelState::WorkspaceNotAdded.as_str(),
        "workspace-not-added"
    );
    assert_eq!(ChannelState::Unavailable.as_str(), "unavailable");
    assert_eq!(ChannelState::ManagedInTeams.as_str(), "managed-in-teams");

    assert_eq!(ViewerStatus::In.as_str(), "in");
    assert_eq!(ViewerStatus::NotIn.as_str(), "not-in");
    assert_eq!(ViewerStatus::NotFound.as_str(), "not-found");

    for (o, s) in [
        (AddOutcome::Added, "added"),
        (AddOutcome::AlreadyIn, "already-in"),
        (AddOutcome::NotFound, "not-found"),
        (AddOutcome::NotProjectMember, "not-project-member"),
        (AddOutcome::NotInTeam, "not-in-team"),
        (AddOutcome::Guest, "guest"),
        (AddOutcome::TryAgain, "try-again"),
        (AddOutcome::Refused, "refused"),
    ] {
        assert_eq!(o.as_str(), s);
    }

    assert_eq!(noun_of(WorkspaceEventType::Incident), "incident");
    assert_eq!(noun_of(WorkspaceEventType::Alert), "alert");
    assert_eq!(noun_of(WorkspaceEventType::IncidentEpisode), "episode");
    assert_eq!(noun_of(WorkspaceEventType::AlertEpisode), "episode");
    assert_eq!(
        noun_of(WorkspaceEventType::ScheduledMaintenance),
        "maintenance event"
    );
    assert_eq!(slack_channel_label("ops"), "#ops");
    assert_eq!(slack_channel_label("#ops"), "#ops");

    let uid = Uuid::new_v4();
    let ch = RecordChannel {
        channel_id: "C1".into(),
        workspace_type: WorkspaceType::Slack,
        name: "inc-1".into(),
        url: Some("https://slack.com/app_redirect?channel=C1".into()),
        is_private: Some(true),
        state: ChannelState::Members,
        people: vec![ChannelPerson {
            key: "U1".into(),
            name: "Alice".into(),
            user_id: Some(uid),
            has_profile_picture: true,
            is_viewer: true,
        }],
        people_count: 1,
        viewer: ViewerStatus::In,
        team_name: Some("Core".into()),
    };
    let cj = channels_to_json(&[ch], true);
    assert_eq!(cj["canAddPeople"], true);
    assert_eq!(cj["channels"][0]["people"][0]["isViewer"], true);
    assert_eq!(cj["channels"][0]["teamName"], "Core");

    let ans = AddAnswer {
        channel_state: Some(ChannelState::Archived),
        results: vec![AddResult {
            user_id: uid,
            name: "Alice".into(),
            outcome: AddOutcome::Added,
        }],
    };
    let aj = ans.to_json();
    assert_eq!(aj["channelState"], "archived");
    assert_eq!(aj["results"][0]["outcome"], "added");
    assert_eq!(AddError::NotFound("nf".into()).to_string(), "nf");

    let parsed = read_channels(&json!([
        { "id": "C1", "workspaceType": "Slack", "name": "inc-1", "teamId": "T1" },
        { "id": "C1", "workspaceType": "Slack", "name": "dup" },
        { "id": "", "workspaceType": "Slack", "name": "empty" },
        { "id": "C2", "workspaceType": "Unknown", "name": "bad" }
    ]));
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].team_id.as_deref(), Some("T1"));

    let md = feed_markdown(
        WorkspaceType::Slack,
        "inc-1",
        Some("https://slack.com/app_redirect?channel=C1"),
        true,
        &[FeedMarkdown::builder().text("Alice").build()],
    );
    assert!(md.as_str().contains("#inc-1"), "{md}");

    // workspace_channel_posts pure helpers.
    assert_eq!(
        as_sentences(&["first".into(), "second!".into(), "  ".into()]),
        format!("first. second! {SEND_FAILED_REASON}.")
    );
    let mut r_single = BotPostResponse::default();
    r_single.errors.push(ChannelPostError {
        channel_id: "C1".into(),
        channel_name: "ops".into(),
        error: "not_in_channel".into(),
        refusal: None,
    });
    let single_err = ChannelResult::of("ops", WorkspaceType::Slack, r_single);
    assert!(!single_err.is_posted);
    assert_eq!(single_err.channel_id.as_deref(), Some("C1"));
    assert_eq!(single_err.reason.as_deref(), Some("not_in_channel"));
    assert_eq!(single_err.to_test_json()["isPosted"], false);

    let mut r_multi = BotPostResponse::default();
    r_multi.errors.push(ChannelPostError {
        channel_id: String::new(),
        channel_name: "ops".into(),
        error: "err one".into(),
        refusal: None,
    });
    r_multi.errors.push(ChannelPostError {
        channel_id: String::new(),
        channel_name: "ops".into(),
        error: String::new(),
        refusal: None,
    });
    let multi_err = ChannelResult::of("ops", WorkspaceType::Slack, r_multi);
    assert_eq!(
        multi_err.reason.as_deref(),
        Some("err one. Failed to send message.")
    );

    let mut r_posted = BotPostResponse::default();
    r_posted.threads.push(PostedThread {
        channel_id: "C1".into(),
        channel_name: "ops".into(),
        thread_id: "1.2".into(),
        first_thread_id: None,
        team_id: None,
        is_thread_gone: false,
    });
    let posted = ChannelResult::of("ops", WorkspaceType::Slack, r_posted);
    assert!(posted.is_posted);
    assert_eq!(
        posted.to_test_json(),
        json!({ "channelName": "ops", "isPosted": true })
    );

    let slack_nf = ChannelResult::of("missing", WorkspaceType::Slack, BotPostResponse::default());
    assert!(!slack_nf.is_posted);
    let mm_nf = ChannelResult::of(
        "missing",
        WorkspaceType::Mattermost,
        BotPostResponse::default(),
    );
    assert!(mm_nf
        .reason
        .as_deref()
        .unwrap_or("")
        .contains("Mattermost channel missing"));
    let blank_reason = ChannelResult::not_posted("c", None, "  ".into());
    assert_eq!(blank_reason.to_test_json()["reason"], SEND_FAILED_REASON);
}

#[tokio::test]
async fn workspace_channel_members_read_and_add_across_all_four_workspaces_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (origin, _mock, server) = start_mock().await?;

    let (project_id, alice) =
        seed_project_and_user(&pool, "Alice Admin", "alice@acme.test").await?;
    let bob = Uuid::new_v4();
    let guest = Uuid::new_v4();
    let missing_u = Uuid::new_v4();
    let outsider = Uuid::new_v4();
    let retry_u = Uuid::new_v4();
    let refused_u = Uuid::new_v4();
    let mm_outside = Uuid::new_v4();
    seed_user(&pool, bob, "Bob Member", "bob@acme.test").await?;
    seed_user(&pool, guest, "Guest User", "guest@acme.test").await?;
    seed_user(&pool, missing_u, "No Account", "nobody@acme.test").await?;
    seed_user(&pool, outsider, "Outsider", "outsider@other.test").await?;
    seed_user(&pool, retry_u, "Retry Person", "retry@acme.test").await?;
    seed_user(&pool, refused_u, "Refused Person", "refused@acme.test").await?;
    seed_user(&pool, mm_outside, "MM Outside", "outside@acme.test").await?;

    let team_id = Uuid::new_v4();
    let empty_team = Uuid::new_v4();
    for (tid, tname) in [(team_id, "Ops"), (empty_team, "Empty")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(tname)
        .bind(format!("t-{}", tid.simple()))
        .execute(&pool)
        .await?;
    }
    for u in [alice, bob, guest, missing_u, retry_u, refused_u, mm_outside] {
        add_member_to_team(&pool, project_id, team_id, u).await?;
    }

    seed_user_workspace_link(&pool, project_id, alice, "Slack", "U_ALICE").await?;
    seed_user_workspace_link(&pool, project_id, alice, "Mattermost", MM_USER_ALICE).await?;
    seed_user_workspace_link(&pool, project_id, alice, "Matrix", "@alice:matrix.test").await?;
    seed_user_workspace_link(&pool, project_id, bob, "Matrix", "@bob:matrix.test").await?;
    seed_user_workspace_link(&pool, project_id, retry_u, "Matrix", "@retry:matrix.test").await?;

    seed_workspace_auth(
        &pool,
        project_id,
        "Slack",
        "T_ACME",
        "xoxb-tok",
        json!({ "teamId": "T_ACME", "botUserId": "U_BOT" }),
    )
    .await?;
    seed_workspace_auth(
        &pool,
        project_id,
        "MicrosoftTeams",
        TENANT_ID,
        "teams-tok",
        json!({
            "tenantId": TENANT_ID,
            "availableTeams": {
                TEAMS_TEAM_ID: { "id": TEAMS_TEAM_ID, "name": "SRE Team" }
            }
        }),
    )
    .await?;
    seed_workspace_auth(
        &pool,
        project_id,
        "Mattermost",
        MM_TEAM_ID,
        &json!({ "serverUrl": origin, "accessToken": "mm-bot-tok", "teamId": MM_TEAM_ID }).to_string(),
        json!({ "serverUrl": origin, "teamId": MM_TEAM_ID, "teamName": "acme-mm", "botUserId": MM_BOT_ID }),
    )
    .await?;
    seed_workspace_auth(
        &pool,
        project_id,
        "Matrix",
        origin.as_str(),
        &json!({ "homeserverUrl": origin, "accessToken": "mx-tok" }).to_string(),
        json!({ "homeserverUrl": origin, "botUserId": "@bot:matrix.test" }),
    )
    .await?;

    let inc_id = seed_incident(&pool, project_id).await?;
    let record = ChannelRecord {
        kind: WorkspaceEventType::Incident,
        id: inc_id,
        project_id,
    };

    let posts = build_posts(&pool, &origin, true);
    let cache = Arc::new(LocalCacheBackend::new(128));
    let members = ChannelMembers::new(
        posts,
        pool.clone(),
        cache,
        DashboardUrl::new(true, "oneuptime.test"),
    );
    assert!(format!("{members:?}").contains("ChannelMembers"));

    let channels = vec![
        StoredChannel {
            id: "C_OK".into(),
            workspace_type: WorkspaceType::Slack,
            name: "inc-1".into(),
            team_id: Some("T_ACME".into()),
        },
        StoredChannel {
            id: "C_ARCH".into(),
            workspace_type: WorkspaceType::Slack,
            name: "inc-arch".into(),
            team_id: Some("T_ACME".into()),
        },
        StoredChannel {
            id: "C_GONE".into(),
            workspace_type: WorkspaceType::Slack,
            name: "inc-gone".into(),
            team_id: Some("T_ACME".into()),
        },
        StoredChannel {
            id: "C_AUTH".into(),
            workspace_type: WorkspaceType::Slack,
            name: "inc-auth".into(),
            team_id: Some("T_ACME".into()),
        },
        StoredChannel {
            id: "C_DOWN".into(),
            workspace_type: WorkspaceType::Slack,
            name: "inc-down".into(),
            team_id: Some("T_ACME".into()),
        },
        StoredChannel {
            id: "C_PUB_NOT_IN".into(),
            workspace_type: WorkspaceType::Slack,
            name: "inc-pub".into(),
            team_id: Some("T_ACME".into()),
        },
        StoredChannel {
            id: "19:chan@thread.tacv2".into(),
            workspace_type: WorkspaceType::MicrosoftTeams,
            name: "Incidents".into(),
            team_id: Some(TEAMS_TEAM_ID.into()),
        },
        StoredChannel {
            id: MM_CHAN_ID.into(),
            workspace_type: WorkspaceType::Mattermost,
            name: "inc-mm".into(),
            team_id: Some(MM_TEAM_ID.into()),
        },
        StoredChannel {
            id: MM_CHAN_ARCHIVED.into(),
            workspace_type: WorkspaceType::Mattermost,
            name: "inc-mm-arch".into(),
            team_id: Some(MM_TEAM_ID.into()),
        },
        StoredChannel {
            id: MM_CHAN_404.into(),
            workspace_type: WorkspaceType::Mattermost,
            name: "inc-mm-404".into(),
            team_id: Some(MM_TEAM_ID.into()),
        },
        StoredChannel {
            id: MM_CHAN_500.into(),
            workspace_type: WorkspaceType::Mattermost,
            name: "inc-mm-500".into(),
            team_id: Some(MM_TEAM_ID.into()),
        },
        StoredChannel {
            id: "!room1:matrix.test".into(),
            workspace_type: WorkspaceType::Matrix,
            name: "Inc Matrix".into(),
            team_id: None,
        },
        StoredChannel {
            id: "!gone:matrix.test".into(),
            workspace_type: WorkspaceType::Matrix,
            name: "Gone Matrix".into(),
            team_id: None,
        },
        StoredChannel {
            id: "!unauth:matrix.test".into(),
            workspace_type: WorkspaceType::Matrix,
            name: "Unauth Matrix".into(),
            team_id: None,
        },
        StoredChannel {
            id: "!down:matrix.test".into(),
            workspace_type: WorkspaceType::Matrix,
            name: "Down Matrix".into(),
            team_id: None,
        },
    ];

    // 1. Read across all 4 workspaces (viewer = alice, then second read hits Slack users.info cache).
    let read_res = members.read(&record, &channels, Some(alice)).await?;
    assert_eq!(read_res.len(), channels.len());
    let state_of = |id: &str| {
        read_res
            .iter()
            .find(|c| c.channel_id == id)
            .map(|c| c.state)
    };
    assert_eq!(state_of("C_OK"), Some(ChannelState::Members));
    assert_eq!(state_of("C_ARCH"), Some(ChannelState::Archived));
    assert_eq!(state_of("C_GONE"), Some(ChannelState::Unreachable));
    assert_eq!(state_of("C_AUTH"), Some(ChannelState::NotConnected));
    assert_eq!(state_of("C_DOWN"), Some(ChannelState::Unavailable));
    assert_eq!(
        state_of("19:chan@thread.tacv2"),
        Some(ChannelState::ManagedInTeams)
    );
    assert_eq!(state_of(MM_CHAN_ID), Some(ChannelState::Members));
    assert_eq!(state_of(MM_CHAN_ARCHIVED), Some(ChannelState::Archived));
    assert_eq!(state_of(MM_CHAN_404), Some(ChannelState::Unreachable));
    assert_eq!(state_of(MM_CHAN_500), Some(ChannelState::Unavailable));
    assert_eq!(state_of("!room1:matrix.test"), Some(ChannelState::Members));
    assert_eq!(
        state_of("!gone:matrix.test"),
        Some(ChannelState::Unreachable)
    );
    assert_eq!(
        state_of("!unauth:matrix.test"),
        Some(ChannelState::NotConnected)
    );
    assert_eq!(
        state_of("!down:matrix.test"),
        Some(ChannelState::Unavailable)
    );

    // Second read with viewer = bob exercises cache hit + ViewerStatus::NotIn.
    let read_bob = members.read(&record, &channels[0..1], Some(bob)).await?;
    assert_eq!(read_bob[0].viewer, ViewerStatus::NotIn);

    // 2. Add validation refusals: unknown channel, Teams channel, empty team, >ADD_MAX_PEOPLE.
    assert!(matches!(
        members
            .add(&record, &channels, "C_UNKNOWN", alice, &[bob], &[])
            .await,
        Err(AddError::NotFound(_))
    ));
    assert!(matches!(
        members
            .add(
                &record,
                &channels,
                "19:chan@thread.tacv2",
                alice,
                &[bob],
                &[]
            )
            .await,
        Err(AddError::Refused(_))
    ));
    assert!(matches!(
        members
            .add(&record, &channels, "C_OK", alice, &[], &[empty_team])
            .await,
        Err(AddError::Refused(_))
    ));
    assert!(matches!(
        members
            .add(&record, &channels, "C_OK", alice, &[], &[])
            .await,
        Err(AddError::Refused(_))
    ));
    let too_many: Vec<Uuid> = (0..=ADD_MAX_PEOPLE).map(|_| Uuid::new_v4()).collect();
    assert!(matches!(
        members
            .add(&record, &channels, "C_OK", alice, &too_many, &[])
            .await,
        Err(AddError::Refused(_))
    ));

    // 3. Add to Slack C_OK covering every AddOutcome (Added, AlreadyIn, Guest, NotFound,
    // NotProjectMember, TryAgain, Refused) + IncidentFeed & WorkspaceNotificationLog writes.
    let slack_add = members
        .add(
            &record,
            &channels,
            "C_OK",
            alice,
            &[alice, bob, guest, missing_u, outsider, retry_u, refused_u],
            &[team_id],
        )
        .await?;
    let outcome_for = |ans: &AddAnswer, u: Uuid| {
        ans.results
            .iter()
            .find(|r| r.user_id == u)
            .map(|r| r.outcome)
    };
    assert_eq!(outcome_for(&slack_add, alice), Some(AddOutcome::AlreadyIn));
    assert_eq!(outcome_for(&slack_add, bob), Some(AddOutcome::Added));
    assert_eq!(outcome_for(&slack_add, guest), Some(AddOutcome::Guest));
    assert_eq!(
        outcome_for(&slack_add, missing_u),
        Some(AddOutcome::NotFound)
    );
    assert_eq!(
        outcome_for(&slack_add, outsider),
        Some(AddOutcome::NotProjectMember)
    );
    assert_eq!(outcome_for(&slack_add, retry_u), Some(AddOutcome::TryAgain));
    assert_eq!(
        outcome_for(&slack_add, refused_u),
        Some(AddOutcome::Refused)
    );

    // Public Slack channel where bot is not yet in triggers conversations.join retry.
    let _pub_add = members
        .add(&record, &channels, "C_PUB_NOT_IN", alice, &[bob], &[])
        .await?;

    // Archived Slack channel returns channel_state = Archived without trying anyone.
    let arch_add = members
        .add(&record, &channels, "C_ARCH", alice, &[bob], &[])
        .await?;
    assert_eq!(arch_add.channel_state, Some(ChannelState::Archived));

    // 4. Add to Mattermost: Added, AlreadyIn (alice), NotInTeam (mm_outside), NotFound (missing_u), Archived.
    let mm_add = members
        .add(
            &record,
            &channels,
            MM_CHAN_ID,
            alice,
            &[alice, bob, mm_outside, missing_u],
            &[],
        )
        .await?;
    assert_eq!(outcome_for(&mm_add, alice), Some(AddOutcome::AlreadyIn));
    assert_eq!(outcome_for(&mm_add, bob), Some(AddOutcome::Added));
    assert_eq!(
        outcome_for(&mm_add, mm_outside),
        Some(AddOutcome::NotInTeam)
    );
    assert_eq!(outcome_for(&mm_add, missing_u), Some(AddOutcome::NotFound));

    let mm_arch = members
        .add(&record, &channels, MM_CHAN_ARCHIVED, alice, &[bob], &[])
        .await?;
    assert_eq!(mm_arch.channel_state, Some(ChannelState::Archived));

    // 5. Add to Matrix: Added (bob), AlreadyIn (alice), TryAgain (retry_u), NotFound (missing_u).
    let mx_add = members
        .add(
            &record,
            &channels,
            "!room1:matrix.test",
            alice,
            &[alice, bob, retry_u, missing_u],
            &[],
        )
        .await?;
    assert_eq!(outcome_for(&mx_add, alice), Some(AddOutcome::AlreadyIn));
    assert_eq!(outcome_for(&mx_add, bob), Some(AddOutcome::Added));
    assert_eq!(outcome_for(&mx_add, retry_u), Some(AddOutcome::TryAgain));
    assert_eq!(outcome_for(&mx_add, missing_u), Some(AddOutcome::NotFound));

    let feed_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1"#)
            .bind(inc_id)
            .fetch_one(&pool)
            .await?;
    assert!(
        feed_count >= 3,
        "expected feed entries for Slack/MM/Matrix adds"
    );

    server.abort();
    Ok(())
}

#[tokio::test]
async fn workspace_posted_messages_delete_and_teams_team_lookup_and_rule_test_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (origin, mock, server) = start_mock().await?;

    let (project_id, user_id) = seed_project_and_user(&pool, "Tester", "tester@acme.test").await?;
    let chat_id = "19:chat-1@thread.v2";
    seed_workspace_auth(
        &pool,
        project_id,
        "Slack",
        "TACME0001",
        "xoxb-tok",
        json!({ "teamId": "TACME0001", "botUserId": "B_ACME" }),
    )
    .await?;
    seed_workspace_auth(
        &pool,
        project_id,
        "MicrosoftTeams",
        TENANT_ID,
        "teams-tok",
        json!({
            "tenantId": TENANT_ID,
            "botId": "teams-app-cid",
            "installedTeams": {
                "19:ops-team@thread.tacv2": {
                    "graphTeamId": TEAMS_TEAM_ID,
                    "teamsThreadId": "19:ops-team@thread.tacv2",
                    "name": "Ops Team",
                    "serviceUrl": origin
                }
            },
            "availableTeams": {
                TEAMS_TEAM_ID: { "id": TEAMS_TEAM_ID, "name": "Ops Team" }
            },
            "availableChats": {
                chat_id: { "id": chat_id, "name": "Ops Chat", "serviceUrl": origin }
            }
        }),
    )
    .await?;
    seed_workspace_auth(
        &pool,
        project_id,
        "Mattermost",
        MM_TEAM_ID,
        &json!({ "serverUrl": origin, "accessToken": "mm-tok", "teamId": MM_TEAM_ID }).to_string(),
        json!({ "serverUrl": origin, "teamId": MM_TEAM_ID }),
    )
    .await?;
    seed_workspace_auth(
        &pool,
        project_id,
        "Matrix",
        origin.as_str(),
        &json!({ "homeserverUrl": origin, "accessToken": "mx-tok" }).to_string(),
        json!({ "homeserverUrl": origin }),
    )
    .await?;

    // 1. workspace_posted_messages: delete across all 4 workspaces + empty id + missing chat + 404/500 + forget_logged_text.
    let posts = build_posts(&pool, &origin, true);
    let log_deleted_id = Uuid::new_v4();
    let log_failed_id = Uuid::new_v4();
    for (lid, ws, cid, tid) in [
        (log_deleted_id, "Slack", "C1", "1700.1"),
        (log_failed_id, "Mattermost", MM_CHAN_ID, "post-500"),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationLog"
               ("_id", "version", "projectId", "workspaceType", "channelId", "threadId", "message", "status", "statusMessage")
               VALUES ($1, 1, $2, $3, $4, $5, 'sensitive secret text', 'Success', 'posted')"#,
        )
        .bind(lid)
        .bind(project_id)
        .bind(ws)
        .bind(cid)
        .bind(tid)
        .execute(&pool)
        .await?;
    }

    let mk_posted = |ws: WorkspaceType, ch: &str, mid: &str, team: Option<&str>, is_chat: bool| {
        let mut m = WorkspacePostedMessage::new(ws, ch, mid);
        m.team_id = team.map(str::to_string);
        m.is_chat = is_chat;
        m
    };
    let msgs = vec![
        mk_posted(WorkspaceType::Slack, "C1", "1700.1", None, false),
        mk_posted(WorkspaceType::Slack, "C1", "", None, false),
        mk_posted(
            WorkspaceType::MicrosoftTeams,
            "19:chan@thread.tacv2",
            "act-1",
            Some(TEAMS_TEAM_ID),
            false,
        ),
        mk_posted(
            WorkspaceType::MicrosoftTeams,
            chat_id,
            "act-chat",
            None,
            true,
        ),
        mk_posted(
            WorkspaceType::MicrosoftTeams,
            "19:missing-chat@thread.v2",
            "act-miss",
            None,
            true,
        ),
        mk_posted(
            WorkspaceType::Mattermost,
            MM_CHAN_ID,
            "post-ok",
            None,
            false,
        ),
        mk_posted(
            WorkspaceType::Mattermost,
            MM_CHAN_ID,
            "post-404",
            None,
            false,
        ),
        mk_posted(
            WorkspaceType::Mattermost,
            MM_CHAN_ID,
            "post-500",
            None,
            false,
        ),
        mk_posted(
            WorkspaceType::Matrix,
            "!r:matrix.test",
            "$ev-ok",
            None,
            false,
        ),
        mk_posted(
            WorkspaceType::Matrix,
            "!r:matrix.test",
            "$ev-404",
            None,
            false,
        ),
        mk_posted(
            WorkspaceType::Matrix,
            "!r:matrix.test",
            "$ev-500",
            None,
            false,
        ),
    ];
    let deletion = posts.delete_messages(project_id, &msgs).await;
    assert_eq!(deletion.deleted.len(), 7);
    assert_eq!(deletion.not_deleted.len(), 4);

    // Unconfigured Teams app returns an error cleanly.
    let posts_no_teams = build_posts(&pool, &origin, false);
    let no_app = posts_no_teams
        .delete_messages(project_id, &msgs[2..3])
        .await;
    assert_eq!(no_app.not_deleted.len(), 1);
    assert!(no_app.not_deleted[0]
        .reason
        .contains("Microsoft Teams app is not set up"));

    // Disconnected project returns "no longer connected".
    let disc_proj = Uuid::new_v4();
    let disc_del = posts.delete_messages(disc_proj, &msgs[0..1]).await;
    assert_eq!(disc_del.not_deleted.len(), 1);
    assert!(disc_del.not_deleted[0]
        .reason
        .contains("no longer connected"));

    forget_logged_text(&pool, project_id, &deletion, "[redacted]").await;
    let row_del: (String, String) = sqlx::query_as(
        r#"SELECT "message", "statusMessage" FROM "WorkspaceNotificationLog" WHERE "_id" = $1"#,
    )
    .bind(log_deleted_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row_del.0, "[redacted]");
    assert!(row_del.1.contains("then deleted"));
    let row_fail: (String, String) = sqlx::query_as(
        r#"SELECT "message", "statusMessage" FROM "WorkspaceNotificationLog" WHERE "_id" = $1"#,
    )
    .bind(log_failed_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row_fail.0, "[redacted]");
    assert!(row_fail.1.contains("could not delete"));

    // 2. workspace_channel_posts::teams_team_of: blank -> single team, by id, by name, Graph refresh
    // (duplicate names, unknown name, Graph error with UUID vs name, disconnected project).
    assert_eq!(
        posts.teams_team_of(project_id, "", "summary").await,
        Ok(Some(TEAMS_TEAM_ID.to_string()))
    );
    assert_eq!(
        posts
            .teams_team_of(project_id, TEAMS_TEAM_ID, "summary")
            .await,
        Ok(Some(TEAMS_TEAM_ID.to_string()))
    );
    assert_eq!(
        posts.teams_team_of(project_id, "ops team", "summary").await,
        Ok(Some(TEAMS_TEAM_ID.to_string()))
    );
    // Refresh from Graph finds duplicate names -> NoTeam::Unknown.
    mock.lock().teams_graph_teams = vec![
        json!({ "id": Uuid::new_v4().to_string(), "displayName": "DupTeam" }),
        json!({ "id": Uuid::new_v4().to_string(), "displayName": "DupTeam" }),
    ];
    assert!(matches!(
        posts.teams_team_of(project_id, "DupTeam", "summary").await,
        Err(NoTeam::Unknown(msg)) if msg.contains("2 Microsoft Teams teams")
    ));
    // Unknown name -> NoTeam::Unknown.
    assert!(matches!(
        posts.teams_team_of(project_id, "NoSuchTeam", "report").await,
        Err(NoTeam::Unknown(msg)) if msg.contains("was not found")
    ));
    // Unknown UUID passes through when Graph doesn't list it.
    let unknown_uuid = Uuid::new_v4().to_string();
    assert_eq!(
        posts
            .teams_team_of(project_id, &unknown_uuid, "report")
            .await,
        Ok(Some(unknown_uuid.clone()))
    );
    // Graph failure: UUID passes through, name returns NoTeam::Unknown.
    mock.lock().teams_graph_fail = true;
    assert_eq!(
        posts
            .teams_team_of(project_id, &unknown_uuid, "report")
            .await,
        Ok(Some(unknown_uuid))
    );
    assert!(matches!(
        posts
            .teams_team_of(project_id, "AnotherName", "report")
            .await,
        Err(NoTeam::Unknown(_))
    ));
    // Disconnected project passes through.
    assert_eq!(
        posts.teams_team_of(disc_proj, "Any", "report").await,
        Ok(Some("Any".to_string()))
    );

    // 3. record_channels::rule_test (`test_rule`):
    // Missing rule -> Refused("Rule not found").
    assert!(matches!(
        test_rule(&posts, &pool, Uuid::new_v4(), user_id).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("Rule not found")
    ));

    let rule_create_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
           VALUES ($1, 1, $2, 'Sev1 Slack', 'Slack', 'Incident', $3)"#,
    )
    .bind(rule_create_id)
    .bind(project_id)
    .bind(json!({
        "shouldCreateNewChannel": true,
        "newChannelTemplateName": "sev1-",
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "ops"
    }))
    .execute(&pool)
    .await?;

    // Unconnected tester -> Refused.
    assert!(matches!(
        test_rule(&posts, &pool, rule_create_id, user_id).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("not connected to Slack")
    ));

    // Connect tester and run with `name_taken` retry -> succeeds and logs in WorkspaceNotificationLog!
    seed_user_workspace_link(&pool, project_id, user_id, "Slack", "U_TESTER").await?;
    mock.lock().slack_name_taken_once = true;
    test_rule(&posts, &pool, rule_create_id, user_id).await?;

    // Missing existing channel -> Refused.
    let rule_missing_ch = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
           VALUES ($1, 1, $2, 'Missing Chan', 'Slack', 'SecurityCase', $3)"#,
    )
    .bind(rule_missing_ch)
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "nonexistent-chan"
    }))
    .execute(&pool)
    .await?;
    assert!(matches!(
        test_rule(&posts, &pool, rule_missing_ch, user_id).await,
        Err(RuleTestError::Refused(_))
    ));

    // Teams rule testing: post to existing chat (ok) + missing teamId on create channel (Refused).
    seed_user_workspace_link(&pool, project_id, user_id, "MicrosoftTeams", "entra-u1").await?;
    let teams_chat_rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
           VALUES ($1, 1, $2, 'Teams Chat', 'MicrosoftTeams', 'Incident', $3)"#,
    )
    .bind(teams_chat_rule)
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChat": true,
        "existingChatIds": [chat_id]
    }))
    .execute(&pool)
    .await?;
    test_rule(&posts, &pool, teams_chat_rule, user_id).await?;

    let teams_no_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
           VALUES ($1, 1, $2, 'Teams Missing Team', 'MicrosoftTeams', 'Incident', $3)"#,
    )
    .bind(teams_no_team)
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "General"
    }))
    .execute(&pool)
    .await?;
    assert!(matches!(
        test_rule(&posts, &pool, teams_no_team, user_id).await,
        Err(RuleTestError::Refused(msg)) if msg.contains("requires a team")
    ));

    // 4. record_channels::video_calls via LiveWorkspaceMessaging::send_message on Incident creation:
    // Slack Huddle rule (resolving existing channel "war-room") + invalid UUID connection rule (logs failure feed).
    let huddle_rule_id = Uuid::new_v4();
    let bad_vc_rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
           ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
           VALUES
             ($1, 1, $3, 'Start Huddle', 'Slack', 'Incident', $4),
             ($2, 1, $3, 'Bad VC Rule', 'Slack', 'Incident', $5)"#,
    )
    .bind(huddle_rule_id)
    .bind(bad_vc_rule_id)
    .bind(project_id)
    .bind(json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": "war-room",
        "shouldStartVideoCall": true,
        "videoCallSource": "SlackHuddle",
        "filters": [],
        "filterCondition": "All"
    }))
    .bind(json!({
        "shouldStartVideoCall": true,
        "videoCallSource": "not-a-valid-uuid",
        "filters": [],
        "filterCondition": "All"
    }))
    .execute(&pool)
    .await?;

    let inc_id = seed_incident(&pool, project_id).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let messaging = LiveWorkspaceMessaging::new(pool.clone(), service, "https://oneuptime.test")
        .with_slack_client(SlackClient::new(format!("{origin}/api/"), false))
        .with_topic_settle_time(Duration::from_millis(10));

    let vc_record = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Incident,
        inc_id.to_string(),
    );
    messaging.start_video_calls_for_record(&vc_record).await?;
    // Running a second time deduplicates against the existing Slack huddle.
    messaging.start_video_calls_for_record(&vc_record).await?;

    let huddle_calls: Vec<String> = sqlx::query_scalar(
        r#"SELECT "joinUrl" FROM "IncidentVideoCall" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        huddle_calls
            .iter()
            .any(|u| u.contains("TACME0001") && u.contains("CHUDDLE01")),
        "expected Slack huddle video call created, got {huddle_calls:?}"
    );

    let failed_feeds: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'VideoCallFailed'"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    assert!(failed_feeds >= 1, "expected VideoCallFailed feed entry");

    // Verify PgService find_table smoke check still works.
    assert!(find_table("IncidentVideoCall").is_some());
    let _ = InteractionProps::root();

    server.abort();
    Ok(())
}

/// Resolved incidents and resolved alerts must never start new video calls, including when a
/// queued `RecordVideoCalls` job runs or retries after the record has already resolved (#21284).
#[tokio::test]
async fn live_pg_resolved_incident_and_alert_do_not_start_video_calls() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (origin, _mock, server) = start_mock().await?;
    let (project_id, _user_id) =
        seed_project_and_user(&pool, "ResolvedCo", "resolved-vc@example.com").await?;
    seed_workspace_auth(
        &pool,
        project_id,
        "Slack",
        "T_ACME_RES",
        "xoxb-res",
        json!({}),
    )
    .await?;

    for event_type in ["Incident", "Alert"] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule"
               ("_id", "version", "projectId", "name", "workspaceType", "eventType", "notificationRule")
               VALUES ($1, 1, $2, $3, 'Slack', $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(format!("Huddle on {event_type}"))
        .bind(event_type)
        .bind(json!({
            "shouldPostToExistingChannel": true,
            "existingChannelNames": "war-room",
            "shouldStartVideoCall": true,
            "videoCallSource": "SlackHuddle",
            "filters": [],
            "filterCondition": "All"
        }))
        .execute(&pool)
        .await?;
    }

    // Seed a resolved Incident (isResolvedState = true) and a resolved Alert.
    let inc_resolved_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isResolvedState")
           VALUES ($1, 1, $2, 'Resolved', $3, '#00ff00', 3, true)"#,
    )
    .bind(inc_resolved_state)
    .bind(project_id)
    .bind(format!("st-{}", inc_resolved_state.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev-{}", inc_sev.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Already Resolved Incident', $5, 1, $3, $4)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_resolved_state)
    .bind(inc_sev)
    .bind(format!("inc-{}", inc_id.simple()))
    .execute(&pool)
    .await?;

    let alert_resolved_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isResolvedState")
           VALUES ($1, 1, $2, 'Resolved', '#00ff00', 3, true)"#,
    )
    .bind(alert_resolved_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", alert_sev.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber", "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'Already Resolved Alert', 1, $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_resolved_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let messaging = LiveWorkspaceMessaging::new(pool.clone(), service, "https://oneuptime.test")
        .with_slack_client(SlackClient::new(format!("{origin}/api/"), false))
        .with_topic_settle_time(Duration::from_millis(10));

    let inc_record = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Incident,
        inc_id.to_string(),
    );
    let alert_record = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::Alert,
        alert_id.to_string(),
    );
    messaging.start_video_calls_for_record(&inc_record).await?;
    messaging
        .start_video_calls_for_record(&alert_record)
        .await?;

    let inc_calls: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentVideoCall" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    let alert_calls: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertVideoCall" WHERE "alertId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    let inc_failed: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'VideoCallFailed'"#,
    )
    .bind(inc_id)
    .fetch_one(&pool)
    .await?;
    let alert_failed: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertFeed" WHERE "alertId" = $1 AND "alertFeedEventType" = 'VideoCallFailed'"#,
    )
    .bind(alert_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(inc_calls, 0, "resolved incident must not start video calls");
    assert_eq!(alert_calls, 0, "resolved alert must not start video calls");
    assert_eq!(inc_failed, 0, "resolved incident must not log failed calls");
    assert_eq!(alert_failed, 0, "resolved alert must not log failed calls");

    server.abort();
    Ok(())
}
