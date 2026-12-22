//! Posting into Slack, Microsoft Teams (channels and chats), Mattermost and Matrix channels
//! times each post into `notification.send.duration` and counts it in `notification.send.count`,
//! while a channel that could not be found counts an untimed failure and a blocked project counts
//! an untimed `not_sent` (Node's `WorkspaceDeliveryMetrics.ts::WorkspaceChannelPosts`).

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_runtime::app_metrics::notification::{
    CHANNEL, DESTINATION, ON_CALL_PAGE, OUTCOME, PROVIDER, PROVIDER_CONFIG, SEND_COUNT,
    SEND_DURATION,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT: &str = "11111111-2222-4333-8444-555555555555";
const TEAM: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const MM_TEAM: &str = "mmteamaaaaaaaaaaaaaaaaaaaa";
const TEAMS_CHAT: &str = "19:ops-chat@unq.gbl.spaces";

#[derive(Debug, Default)]
struct FakeWorkspaces {
    refusals: Vec<(Vec<String>, u16, Value)>,
}

type SharedFake = Arc<Mutex<FakeWorkspaces>>;

fn refuse(shared: &SharedFake, words: &[&str], status: u16, body: Value) {
    shared.lock().refusals.push((
        words.iter().map(ToString::to_string).collect(),
        status,
        body,
    ));
}

fn clear_refusals(shared: &SharedFake) {
    shared.lock().refusals.clear();
}

async fn fake_answer(
    State(shared): State<SharedFake>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8_lossy()
        .to_string();
    let parsed_body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect(),
        )
    });
    let fingerprint = format!("{method} {path} {parsed_body}");
    if let Some((_, status, refusal)) = shared
        .lock()
        .refusals
        .iter()
        .find(|(words, ..)| words.iter().all(|w| fingerprint.contains(w.as_str())))
    {
        let status = StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return (status, Json(refusal.clone())).into_response();
    }
    let ok = |v: Value| Json(v).into_response();
    match (method.as_str(), path.as_str()) {
        // Slack
        ("POST", "/api/conversations.list") => ok(json!({
            "ok": true,
            "channels": [
                { "id": "C_OPS", "name": "ops" },
                { "id": "C_INC", "name": "incidents" }
            ]
        })),
        ("POST", "/api/conversations.members") => ok(json!({ "ok": true, "members": ["U_BOT"] })),
        ("POST", "/api/chat.postMessage") => ok(json!({
            "ok": true,
            "channel": parsed_body["channel"],
            "ts": "1700000000.000100"
        })),
        ("POST", slack) if slack.starts_with("/api/") && !slack.starts_with("/api/v4/") => {
            ok(json!({ "ok": true }))
        }
        // Microsoft Teams
        ("POST", token) if token.ends_with("/oauth2/v2.0/token") => {
            ok(json!({ "access_token": "fresh-token", "expires_in": 3599 }))
        }
        ("GET", channels) if channels == format!("/v1.0/teams/{TEAM}/channels") => ok(json!({
            "value": [
                { "id": "19:ops@thread.tacv2", "displayName": "Ops", "membershipType": "standard" }
            ]
        })),
        ("POST", activity) if activity.starts_with("/v3/conversations/") => {
            ok(json!({ "id": "activity-1" }))
        }
        // Mattermost
        ("GET", channel) if channel.starts_with("/api/v4/teams/") => {
            let name = channel.rsplit('/').next().unwrap_or_default();
            if name == "missing-mm" {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "id": "app.channel.get_by_name.missing.app_error", "message": "not found" })),
                )
                    .into_response();
            }
            let letters: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
            ok(json!({
                "id": format!("{letters:a<26}"),
                "name": name,
                "type": "O",
                "team_id": MM_TEAM,
            }))
        }
        ("GET", "/api/v4/users/me/teams") => ok(json!([{ "id": MM_TEAM, "name": "ops" }])),
        ("GET", channels) if channels.contains("/channels") && channels.starts_with("/api/v4/") => {
            ok(json!([]))
        }
        ("POST", "/api/v4/posts") => ok(json!({ "id": "mmpostaaaaaaaaaaaaaaaaaaaa" })),
        // Matrix
        ("GET", "/_matrix/client/v3/joined_rooms") => {
            ok(json!({ "joined_rooms": ["!ops:hs.test"] }))
        }
        ("GET", state) if state.contains("/state/m.room.name") => {
            if state.contains("!ops:hs.test") {
                ok(json!({ "name": "Ops Room" }))
            } else {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "errcode": "M_NOT_FOUND" })),
                )
                    .into_response()
            }
        }
        ("PUT", send) if send.contains("/send/m.room.message/") => {
            ok(json!({ "event_id": "$event1" }))
        }
        _ => ok(json!({})),
    }
}

struct World {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    fake: SharedFake,
    base: String,
    project_id: Uuid,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let fake = SharedFake::default();
        let app = Router::new()
            .fallback(fake_answer)
            .with_state(Arc::clone(&fake));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "post-timing-secret".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Timing', $2)"#,
        )
        .bind(project_id)
        .bind(format!("timing-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _db: db,
            pool,
            service,
            fake,
            base,
            project_id,
        }))
    }

    fn bot_posts(&self) -> WorkspaceBotPosts {
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(self.base.clone());
        teams.graph_origin_override = Some(self.base.clone());
        let teams_app = TeamsAppCredentials::from_settings(|name| {
            Some(
                match name {
                    "MICROSOFT_TEAMS_APP_CLIENT_ID" => "app-id",
                    "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => "app-secret",
                    _ => TENANT,
                }
                .to_string(),
            )
        });
        let ssrf = SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        };
        WorkspaceBotPosts::new(self.pool.clone(), Arc::clone(&self.service))
            .with_slack_client(SlackClient::new(format!("{}/api", self.base), false))
            .with_teams_client(teams)
            .with_teams_app(teams_app)
            .with_ssrf_policy(ssrf)
    }

    async fn connect(&self, workspace: &str) -> TestResult {
        let (token, workspace_project_id, misc_data) = match workspace {
            "Slack" => (
                "xoxb-test".to_string(),
                "T_ACME",
                json!({ "botUserId": "U_BOT" }),
            ),
            "MicrosoftTeams" => (
                "graph-token".to_string(),
                TENANT,
                json!({
                    "botId": "app-id",
                    "teamId": TEAM,
                    "installedTeams": {
                        TEAM: {
                            "graphTeamId": TEAM,
                            "teamsThreadId": "19:team@thread.tacv2",
                            "name": "Ops",
                            "serviceUrl": self.base,
                        }
                    },
                    "availableChats": {
                        TEAMS_CHAT: {
                            "name": "Ops Chat",
                            "serviceUrl": self.base,
                        }
                    }
                }),
            ),
            "Mattermost" => (
                json!({ "serverUrl": self.base, "accessToken": "mm-token", "teamId": MM_TEAM })
                    .to_string(),
                "mm",
                json!({}),
            ),
            _ => (
                json!({ "homeserverUrl": self.base, "accessToken": "mx-token" }).to_string(),
                "mx",
                json!({}),
            ),
        };
        let table = find_table("WorkspaceProjectAuthToken").ok_or("missing auth table")?;
        let row: Map<String, Value> = json!({
            "projectId": self.project_id,
            "workspaceType": workspace,
            "authToken": token,
            "workspaceProjectId": workspace_project_id,
            "miscData": misc_data,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        self.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        Ok(())
    }
}

fn post_labels<'a>(
    channel: &'a str,
    provider: &'a str,
    outcome: &'a str,
) -> [(&'static str, &'a str); 6] {
    [
        (CHANNEL, channel),
        (PROVIDER, provider),
        (PROVIDER_CONFIG, "project"),
        (ON_CALL_PAGE, "false"),
        (OUTCOME, outcome),
        (DESTINATION, "channel"),
    ]
}

fn snapshot(channel: &str, provider: &str, outcome: &str) -> (f64, u64) {
    let labels = post_labels(channel, provider, outcome);
    (SEND_COUNT.sum_of(&labels), SEND_DURATION.count_of(&labels))
}

#[tokio::test]
async fn slack_channel_posts_are_timed_while_missing_channels_and_blocked_projects_are_untimed(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let bots = world.bot_posts();
    let blocks = [PostBlock::Markdown("Database CPU high".to_string())];

    // 1. Successful Slack post -> timed success.
    let before = snapshot("slack", "slack", "success");
    let channels = vec!["ops".to_string()];
    let mut post = BotPost::new(WorkspaceType::Slack, &blocks);
    post.channel_names = &channels;
    let res = bots.post(world.project_id, &post).await;
    assert_eq!(res.threads.len(), 1);
    let after = snapshot("slack", "slack", "success");
    assert_eq!(after.0 - before.0, 1.0);
    assert_eq!(after.1 - before.1, 1);

    // 2. Slack API error -> timed failure.
    let before_fail = snapshot("slack", "slack", "failure");
    refuse(
        &world.fake,
        &["POST", "/api/chat.postMessage"],
        200,
        json!({ "ok": false, "error": "rate_limited" }),
    );
    let res = bots.post(world.project_id, &post).await;
    assert!(res.threads.is_empty());
    let after_fail = snapshot("slack", "slack", "failure");
    assert_eq!(after_fail.0 - before_fail.0, 1.0);
    assert_eq!(after_fail.1 - before_fail.1, 1);
    clear_refusals(&world.fake);

    // 3. Missing Slack channel -> untimed failure (no duration sample).
    let before_missing = snapshot("slack", "slack", "failure");
    let missing = vec!["does-not-exist".to_string()];
    let mut post_missing = BotPost::new(WorkspaceType::Slack, &blocks);
    post_missing.channel_names = &missing;
    let res = bots.post(world.project_id, &post_missing).await;
    assert!(res.threads.is_empty());
    let after_missing = snapshot("slack", "slack", "failure");
    assert_eq!(after_missing.0 - before_missing.0, 1.0);
    assert_eq!(after_missing.1 - before_missing.1, 0);

    // 4. Blocked project -> untimed not_sent for each destination.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(world.project_id)
        .execute(&world.pool)
        .await?;
    let before_blocked = snapshot("slack", "slack", "not_sent");
    let two = vec!["ops".to_string(), "incidents".to_string()];
    let mut post_blocked = BotPost::new(WorkspaceType::Slack, &blocks);
    post_blocked.channel_names = &two;
    let res = bots.post(world.project_id, &post_blocked).await;
    assert!(res.threads.is_empty());
    let after_blocked = snapshot("slack", "slack", "not_sent");
    assert_eq!(after_blocked.0 - before_blocked.0, 2.0);
    assert_eq!(after_blocked.1 - before_blocked.1, 0);
    Ok(())
}

#[tokio::test]
async fn teams_mattermost_and_matrix_channel_posts_record_send_duration() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("MicrosoftTeams").await?;
    world.connect("Mattermost").await?;
    world.connect("Matrix").await?;
    let bots = world.bot_posts();
    let blocks = [PostBlock::Markdown("Alert triggered".to_string())];

    // Microsoft Teams: 1 channel + 1 chat -> 2 timed successes.
    let teams_ok_before = snapshot("microsoft_teams", "microsoft_teams", "success");
    let teams_channels = vec!["Ops".to_string()];
    let teams_chats = vec![TEAMS_CHAT.to_string()];
    let mut teams_post = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
    teams_post.team_id = Some(TEAM);
    teams_post.channel_names = &teams_channels;
    teams_post.chat_ids = &teams_chats;
    let res = bots.post(world.project_id, &teams_post).await;
    assert_eq!(res.threads.len(), 2, "{:?}", res.errors);
    let teams_ok_after = snapshot("microsoft_teams", "microsoft_teams", "success");
    assert_eq!(teams_ok_after.0 - teams_ok_before.0, 2.0);
    assert_eq!(teams_ok_after.1 - teams_ok_before.1, 2);

    // Microsoft Teams Bot Framework error -> timed failure.
    let teams_fail_before = snapshot("microsoft_teams", "microsoft_teams", "failure");
    refuse(
        &world.fake,
        &["POST", "/v3/conversations/"],
        500,
        json!({ "error": { "code": "ServiceError", "message": "boom" } }),
    );
    let mut teams_fail_post = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
    teams_fail_post.team_id = Some(TEAM);
    teams_fail_post.channel_names = &teams_channels;
    let _ = bots.post(world.project_id, &teams_fail_post).await;
    let teams_fail_after = snapshot("microsoft_teams", "microsoft_teams", "failure");
    assert_eq!(teams_fail_after.0 - teams_fail_before.0, 1.0);
    assert_eq!(teams_fail_after.1 - teams_fail_before.1, 1);
    clear_refusals(&world.fake);

    // Mattermost: 1 success (timed), 1 post failure (timed), 1 missing channel (untimed).
    let mm_ok_before = snapshot("mattermost", "mattermost", "success");
    let mm_channels = vec!["ops".to_string()];
    let mut mm_post = BotPost::new(WorkspaceType::Mattermost, &blocks);
    mm_post.channel_names = &mm_channels;
    let res = bots.post(world.project_id, &mm_post).await;
    assert_eq!(res.threads.len(), 1, "{:?}", res.errors);
    let mm_ok_after = snapshot("mattermost", "mattermost", "success");
    assert_eq!(mm_ok_after.0 - mm_ok_before.0, 1.0);
    assert_eq!(mm_ok_after.1 - mm_ok_before.1, 1);

    let mm_fail_before = snapshot("mattermost", "mattermost", "failure");
    refuse(
        &world.fake,
        &["POST", "/api/v4/posts"],
        500,
        json!({ "message": "internal error" }),
    );
    let _ = bots.post(world.project_id, &mm_post).await;
    let mm_fail_after = snapshot("mattermost", "mattermost", "failure");
    assert_eq!(mm_fail_after.0 - mm_fail_before.0, 1.0);
    assert_eq!(mm_fail_after.1 - mm_fail_before.1, 1);
    clear_refusals(&world.fake);

    let mm_missing_before = snapshot("mattermost", "mattermost", "failure");
    let mm_missing = vec!["missing-mm".to_string()];
    let mut mm_missing_post = BotPost::new(WorkspaceType::Mattermost, &blocks);
    mm_missing_post.channel_names = &mm_missing;
    let _ = bots.post(world.project_id, &mm_missing_post).await;
    let mm_missing_after = snapshot("mattermost", "mattermost", "failure");
    assert_eq!(mm_missing_after.0 - mm_missing_before.0, 1.0);
    assert_eq!(mm_missing_after.1 - mm_missing_before.1, 0);

    // Matrix: 1 room success (timed), 1 send failure (timed), 1 missing room (untimed).
    let mx_ok_before = snapshot("matrix", "matrix", "success");
    let mx_rooms = vec!["Ops Room".to_string()];
    let mut mx_post = BotPost::new(WorkspaceType::Matrix, &blocks);
    mx_post.channel_names = &mx_rooms;
    let res = bots.post(world.project_id, &mx_post).await;
    assert_eq!(res.threads.len(), 1, "{:?}", res.errors);
    let mx_ok_after = snapshot("matrix", "matrix", "success");
    assert_eq!(mx_ok_after.0 - mx_ok_before.0, 1.0);
    assert_eq!(mx_ok_after.1 - mx_ok_before.1, 1);

    let mx_fail_before = snapshot("matrix", "matrix", "failure");
    refuse(
        &world.fake,
        &["PUT", "/send/m.room.message/"],
        500,
        json!({ "errcode": "M_UNKNOWN", "error": "server error" }),
    );
    let _ = bots.post(world.project_id, &mx_post).await;
    let mx_fail_after = snapshot("matrix", "matrix", "failure");
    assert_eq!(mx_fail_after.0 - mx_fail_before.0, 1.0);
    assert_eq!(mx_fail_after.1 - mx_fail_before.1, 1);
    clear_refusals(&world.fake);

    let mx_missing_before = snapshot("matrix", "matrix", "failure");
    let mx_missing = vec!["No Such Room".to_string()];
    let mut mx_missing_post = BotPost::new(WorkspaceType::Matrix, &blocks);
    mx_missing_post.channel_names = &mx_missing;
    let _ = bots.post(world.project_id, &mx_missing_post).await;
    let mx_missing_after = snapshot("matrix", "matrix", "failure");
    assert_eq!(mx_missing_after.0 - mx_missing_before.0, 1.0);
    assert_eq!(mx_missing_after.1 - mx_missing_before.1, 0);

    Ok(())
}
