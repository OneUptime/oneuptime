//! The Slack page of Project Settings works from the Dashboard as Node's
//! `SlackAPI` served it, against a fake Slack and a real PostgreSQL: the
//! channels card lists every channel, read page by page and kept as the
//! channel cache; the channel list editor reads that cache (from Slack when
//! there is none) and saves the list it edits; the workspace card says how
//! the project is connected and makes another workspace of an organization
//! the default; and "Send Test" posts a test notification in a channel as
//! the project's bot, its outcome written in Notification Logs. Each route is
//! called as the Dashboard calls it, with the body it sends, and answers what
//! the Dashboard reads, with Node's refusals.
use crate::common;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::common::{send, send_json, user_headers, HttpResponse, TestResult};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::slack_connect::SlackConnectApp;
use ou_domain_platform::slack_settings::NOT_CONNECTED;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

/// A call the fake Slack was sent: its method, the bot token it came with,
/// and its parameters (a form's or a JSON body's).
#[derive(Debug, Clone)]
struct Call {
    method: String,
    token: String,
    params: Map<String, Value>,
}

type Calls = Arc<Mutex<Vec<Call>>>;

fn calls_of(calls: &Calls, method: &str) -> Vec<Call> {
    calls
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .filter(|call| call.method == method)
        .cloned()
        .collect()
}

fn forget(calls: &Calls) {
    calls
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

fn param<'a>(call: &'a Call, name: &str) -> Option<&'a str> {
    call.params.get(name).and_then(Value::as_str)
}

fn channel(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "is_private": id.starts_with('G') })
}

fn refusal(code: &str) -> Value {
    json!({ "ok": false, "error": code })
}

/// `conversations.list`: one workspace's channels over two pages; an
/// organization's workspaces' channels, one of which OneUptime is no longer
/// added to; and tokens Slack refuses.
fn list_channels(call: &Call) -> Value {
    let team = param(call, "team_id").unwrap_or_default();
    let cursor = param(call, "cursor").unwrap_or_default();
    match (call.token.as_str(), team, cursor) {
        ("xoxb-workspace", "", "") => json!({
            "ok": true,
            "channels": [channel("C0GENERAL", "general"), channel("C0OPS", "Ops-Alerts"), json!({ "id": "C0NONAME" })],
            "response_metadata": { "next_cursor": "page-2" },
        }),
        ("xoxb-workspace", "", "page-2") => json!({
            "ok": true,
            "channels": [channel("G0INCIDENTS", "incidents")],
            "response_metadata": { "next_cursor": "" },
        }),
        ("xoxb-organization", "T1", _) => json!({
            "ok": true,
            "channels": [channel("C1OPS", "ops"), channel("C1GENERAL", "general")],
        }),
        ("xoxb-organization", "T2", _) => json!({
            "ok": true,
            "channels": [channel("C2OPS", "ops"), channel("C2ALERTS", "alerts")],
        }),
        ("xoxb-revoked", _, _) => refusal("invalid_auth"),
        _ => refusal("team_not_found"),
    }
}

async fn slack(
    State(calls): State<Calls>,
    Path(method): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Json<Value> {
    let is_json = headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("json"));
    let params: Map<String, Value> = if is_json {
        serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|body| body.as_object().cloned())
            .unwrap_or_default()
    } else {
        url::form_urlencoded::parse(&body)
            .into_owned()
            .map(|(name, value)| (name, Value::String(value)))
            .collect()
    };
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned();
    let call = Call {
        method: method.clone(),
        token,
        params,
    };
    calls
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(call.clone());
    let channel_id = param(&call, "channel").unwrap_or_default();
    Json(match method.as_str() {
        "conversations.list" => list_channels(&call),
        "auth.test" => match call.token.as_str() {
            "xoxb-workspace" => json!({ "ok": true, "team_id": "T0ACME" }),
            "xoxb-in-organization" => {
                json!({ "ok": true, "team_id": "T5", "enterprise_id": " E5 " })
            }
            _ => refusal("account_inactive"),
        },
        "auth.teams.list" => match call.token.as_str() {
            "xoxb-organization-refresh" => json!({
                "ok": true,
                "teams": [
                    { "id": "T1", "name": "East" },
                    { "id": "T4", "name": "North" }
                ]
            }),
            _ => refusal("invalid_auth"),
        },
        "conversations.info" if channel_id == "C0GENERAL" => {
            json!({ "ok": true, "channel": channel("C0GENERAL", "general") })
        }
        "conversations.members" if channel_id == "C0GENERAL" => {
            json!({ "ok": true, "members": ["U0OTHER", "U0BOT"] })
        }
        "chat.postMessage" if channel_id == "C0GENERAL" => {
            json!({ "ok": true, "channel": "C0GENERAL", "ts": "1766100000.000100" })
        }
        _ => refusal("channel_not_found"),
    })
}

async fn fake_slack(calls: Calls) -> TestResult<String> {
    let app = Router::new()
        .route("/api/{method}", post(slack))
        .with_state(calls);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}/api", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(address)
}

/// A platform over `pool` whose Slack is the fake at `slack`: its routes call
/// it, and its bots post through it.
fn platform(pool: &PgPool, slack: &str) -> Router {
    let config = PlatformConfig::default();
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let mut state = PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    )
    .with_hooked_service(Arc::clone(&service))
    .with_workspace_bot_posts(
        WorkspaceBotPosts::new(pool.clone(), service)
            .with_slack_client(SlackClient::new(slack, false)),
    );
    state.slack_connect = SlackConnectApp {
        api_origin: slack.to_owned(),
        ssrf_policy: SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_owned())],
            ..SsrfPolicy::default()
        },
        ..SlackConnectApp::default()
    };
    common::router(Arc::new(state))
}

/// A project named Acme, and its owner `user`, a member of it.
async fn seed_project(pool: &PgPool, project: Uuid, user: Uuid) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified",
               "createdAt", "updatedAt")
           VALUES ($1, 1, 'Ada Admin', $2, $3, true, NOW(), NOW())"#,
    )
    .bind(user)
    .bind(format!("{}@acme.test", user.simple()))
    .bind(format!("u-{}", user.simple()))
    .execute(pool)
    .await?;
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Owners', $3, NOW(), NOW())"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("owners-{}", team.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(())
}

/// Connects `project` to Slack, as a connection Node or this server stored.
async fn connect(
    pool: &PgPool,
    project: Uuid,
    workspace_project_id: &str,
    token: &str,
    misc_data: Value,
) -> TestResult {
    let encrypted = ou_crypto::encrypt(token, &PlatformConfig::default().encryption_secret);
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Slack', $3, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(workspace_project_id)
    .bind(encrypted)
    .bind(misc_data)
    .execute(pool)
    .await?;
    Ok(())
}

async fn misc_data(pool: &PgPool, project: Uuid) -> TestResult<Value> {
    Ok(sqlx::query_scalar(
        r#"SELECT "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack' AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?)
}

/// A channel cache without the times its channels were kept, each checked to
/// be one.
fn without_times(cache: &Value) -> TestResult<Value> {
    let mut cache = cache.as_object().ok_or("the cache is no object")?.clone();
    for entry in cache.values_mut() {
        let entry = entry.as_object_mut().ok_or("a channel is no object")?;
        let at = entry
            .remove("lastUpdated")
            .ok_or("a channel has no lastUpdated")?;
        chrono::DateTime::parse_from_rfc3339(at.as_str().ok_or("lastUpdated is no text")?)?;
    }
    Ok(Value::Object(cache))
}

fn message_of(response: &HttpResponse) -> TestResult<Value> {
    Ok(response.json()?["message"].clone())
}

async fn get(router: &Router, route: &str, headers: &[(&str, &str)]) -> TestResult<HttpResponse> {
    send(router, Method::GET, route, headers, None).await
}

async fn put(
    router: &Router,
    route: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> TestResult<HttpResponse> {
    send_json(router, Method::PUT, route, headers, body).await
}

async fn post_json(
    router: &Router,
    route: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> TestResult<HttpResponse> {
    send_json(router, Method::POST, route, headers, body).await
}

/// The Notification Logs rows of a project's tests: channel, name, thread,
/// status, what the row says, and who sent it.
async fn test_logs(
    pool: &PgPool,
    project: Uuid,
) -> TestResult<Vec<(String, String, Option<String>, String, String, Option<Uuid>)>> {
    Ok(sqlx::query_as(
        r#"SELECT "channelId", "channelName", "threadId", "status", "statusMessage", "userId"
           FROM "WorkspaceNotificationLog"
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack' AND "actionType" = 'SendMessage'
           ORDER BY "createdAt""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn the_slack_page_of_a_project_connected_to_one_workspace() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let calls: Calls = Arc::default();
    let router = platform(&pool, &fake_slack(Arc::clone(&calls)).await?);
    let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
    seed_project(&pool, project, admin).await?;
    let (project_id, admin_id) = (project.to_string(), admin.to_string());
    let admin_headers = user_headers(&admin_id, &project_id);

    // Before the project is connected, each route says so.
    for route in [
        "/api/slack/channels",
        "/api/slack/get-all-channels",
        "/api/slack/workspaces",
    ] {
        let answer = get(&router, route, &admin_headers).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{route}");
        assert_eq!(message_of(&answer)?, json!(NOT_CONNECTED), "{route}");
    }
    let saved = put(
        &router,
        "/api/slack/channel-cache",
        &admin_headers,
        &json!({ "channels": { "general": "C0GENERAL" } }),
    )
    .await?;
    assert_eq!(
        (saved.status, message_of(&saved)?),
        (StatusCode::BAD_REQUEST, json!(NOT_CONNECTED))
    );
    let tested = post_json(
        &router,
        "/api/slack/channels/test",
        &admin_headers,
        &json!({ "channelId": "C0GENERAL" }),
    )
    .await?;
    assert_eq!(
        (tested.status, message_of(&tested)?),
        (
            StatusCode::BAD_REQUEST,
            json!("This project is not connected to Slack. Please go to Project Settings and connect Slack first.")
        )
    );
    assert!(calls_of(&calls, "conversations.list").is_empty());

    connect(
        &pool,
        project,
        "T0ACME",
        "xoxb-workspace",
        json!({ "teamId": "T0ACME", "teamName": "Acme", "botUserId": "U0BOT" }),
    )
    .await?;

    // The workspace card: one workspace. Connected before installs recorded
    // its organization, Slack is asked once, and the answer is kept.
    let one_workspace = json!({
        "isOrganization": false,
        "isInOrganization": false,
        "organizationName": "",
        "workspaces": [],
        "defaultWorkspaceId": null,
        "removedWorkspaces": [],
    });
    for _ in 0..2 {
        let described = get(&router, "/api/slack/workspaces", &admin_headers).await?;
        assert_eq!(described.status, StatusCode::OK, "{}", described.text()?);
        assert_eq!(described.json()?, one_workspace);
    }
    let asked = calls_of(&calls, "auth.test");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].token, "xoxb-workspace");
    assert_eq!(misc_data(&pool, project).await?["enterpriseId"], json!(""));

    // A default workspace is for a whole organization's installation.
    for (body, said) in [
        (
            json!({ "workspaceId": "T0OTHER" }),
            "This project is connected to one Slack workspace. A default workspace is for OneUptime installed for a whole Slack Enterprise organization.",
        ),
        (json!({ "workspaceId": "   " }), "Choose a Slack workspace."),
        (json!({ "workspaceId": 42 }), "Choose a Slack workspace."),
        (json!({}), "Choose a Slack workspace."),
    ] {
        let refused = put(&router, "/api/slack/default-workspace", &admin_headers, &body).await?;
        assert_eq!(
            (refused.status, message_of(&refused)?),
            (StatusCode::BAD_REQUEST, json!(said)),
            "{body}"
        );
    }

    // The channel list editor opens: no channels are kept yet, so they are
    // read from Slack, every page of them, and kept by lower-cased name.
    forget(&calls);
    let opened = get(&router, "/api/slack/get-all-channels", &admin_headers).await?;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.text()?);
    let listed_cache = json!({
        "general": { "id": "C0GENERAL", "name": "general", "workspaceType": "Slack" },
        "ops-alerts": { "id": "C0OPS", "name": "Ops-Alerts", "workspaceType": "Slack" },
        "incidents": { "id": "G0INCIDENTS", "name": "incidents", "workspaceType": "Slack" },
    });
    assert_eq!(without_times(&opened.json()?)?, listed_cache);
    let listings = calls_of(&calls, "conversations.list");
    assert_eq!(
        listings
            .iter()
            .map(|call| (
                call.token.as_str(),
                param(call, "cursor"),
                param(call, "team_id"),
                param(call, "types"),
                param(call, "exclude_archived"),
            ))
            .collect::<Vec<_>>(),
        vec![
            (
                "xoxb-workspace",
                None,
                None,
                Some("public_channel,private_channel"),
                Some("true")
            ),
            (
                "xoxb-workspace",
                Some("page-2"),
                None,
                Some("public_channel,private_channel"),
                Some("true")
            ),
        ]
    );
    let stored = misc_data(&pool, project).await?;
    assert_eq!(without_times(&stored["channelCache"])?, listed_cache);
    // Nothing else of the connection changed.
    assert_eq!(stored["botUserId"], json!("U0BOT"));
    assert_eq!(stored["enterpriseId"], json!(""));

    // Opened again, the kept channels are answered: Slack is not asked.
    forget(&calls);
    let reopened = get(&router, "/api/slack/get-all-channels", &admin_headers).await?;
    assert_eq!(without_times(&reopened.json()?)?, listed_cache);
    assert!(calls_of(&calls, "conversations.list").is_empty());

    // The editor saves its `{ [name]: id }` map: it replaces the list, blank
    // rows left out, and nothing else of the connection changes.
    let saved = put(
        &router,
        "/api/slack/channel-cache",
        &admin_headers,
        &json!({ "channels": { "general": "C0GENERAL", " War-Room ": " C0WARROOM ", "": "C0BLANK", "empty": "" } }),
    )
    .await?;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text()?);
    let edited = json!({
        "general": { "id": "C0GENERAL", "name": "general" },
        "war-room": { "id": "C0WARROOM", "name": "War-Room" },
    });
    assert_eq!(without_times(&saved.json()?["channelCache"])?, edited);
    let stored = misc_data(&pool, project).await?;
    assert_eq!(without_times(&stored["channelCache"])?, edited);
    assert_eq!(stored["teamId"], json!("T0ACME"));
    assert_eq!(stored["botUserId"], json!("U0BOT"));

    // What is no channel list is refused, and nothing is saved.
    for (body, said) in [
        (
            json!({ "channels": { "general": "https://example.com/" } }),
            "\"https://example.com/\" is not a valid Slack channel ID (for example C0123456789).",
        ),
        (
            json!({ "channels": [["general", "C0GENERAL"]] }),
            "channels must be an object mapping Slack channel names to channel IDs.",
        ),
        (
            json!({ "channels": { "general": 7 } }),
            "The channel ID for \"general\" must be a string.",
        ),
    ] {
        let refused = put(&router, "/api/slack/channel-cache", &admin_headers, &body).await?;
        assert_eq!(
            (refused.status, message_of(&refused)?),
            (StatusCode::BAD_REQUEST, json!(said)),
            "{body}"
        );
    }
    assert_eq!(
        without_times(&misc_data(&pool, project).await?["channelCache"])?,
        edited
    );

    // The channels card: every channel, read from Slack now, by name; they
    // are kept beside those kept before.
    let listed = get(&router, "/api/slack/channels", &admin_headers).await?;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text()?);
    assert_eq!(
        listed.json()?,
        json!({
            "channels": [
                { "id": "C0GENERAL", "name": "general" },
                { "id": "G0INCIDENTS", "name": "incidents" },
                { "id": "C0OPS", "name": "Ops-Alerts" },
            ],
        })
    );
    let kept = without_times(&misc_data(&pool, project).await?["channelCache"])?;
    assert_eq!(
        kept.as_object()
            .map(|cache| cache.keys().cloned().collect::<Vec<_>>()),
        Some(vec![
            "general".to_owned(),
            "incidents".to_owned(),
            "ops-alerts".to_owned(),
            "war-room".to_owned()
        ])
    );

    // "Send Test" beside a channel: a test notification, posted as the bot.
    forget(&calls);
    let tested = post_json(
        &router,
        "/api/slack/channels/test",
        &admin_headers,
        &json!({ "channelId": " C0GENERAL " }),
    )
    .await?;
    assert_eq!(tested.status, StatusCode::OK, "{}", tested.text()?);
    assert_eq!(tested.json()?, json!({}));
    let posts = calls_of(&calls, "chat.postMessage");
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].token, "xoxb-workspace");
    assert_eq!(param(&posts[0], "channel"), Some("C0GENERAL"));
    let blocks = posts[0].params["blocks"].to_string();
    for words in [
        "Test notification from OneUptime",
        "This is a test notification sent from the OneUptime project *Acme* by ",
        "Ada Admin",
        "OneUptime can post notifications to this channel. No action is needed.",
    ] {
        assert!(blocks.contains(words), "{words} in {blocks}");
    }
    let logs = test_logs(&pool, project).await?;
    assert_eq!(
        logs,
        vec![(
            "C0GENERAL".to_owned(),
            "general".to_owned(),
            Some("1766100000.000100".to_owned()),
            "Success".to_owned(),
            "Test notification sent from Project Settings".to_owned(),
            Some(admin),
        )]
    );

    // A channel the bot cannot post in: what Slack refused, and a failed row.
    let failed = post_json(
        &router,
        "/api/slack/channels/test",
        &admin_headers,
        &json!({ "channelId": "C0GONE" }),
    )
    .await?;
    assert_eq!(failed.status, StatusCode::BAD_REQUEST, "{}", failed.text()?);
    let said = message_of(&failed)?;
    let said = said.as_str().ok_or("no message")?;
    assert!(
        said.starts_with("Could not send the test notification to #C0GONE. ")
            && said.contains("channel_not_found"),
        "{said}"
    );
    let logs = test_logs(&pool, project).await?;
    assert_eq!(logs.len(), 2, "{logs:?}");
    assert_eq!(
        (logs[1].0.as_str(), logs[1].3.as_str()),
        ("C0GONE", "Error")
    );
    assert!(logs[1].4.contains("channel_not_found"), "{:?}", logs[1]);

    // What names no Slack channel is refused before anything is sent.
    forget(&calls);
    for (body, said) in [
        (
            json!({}),
            "Please choose a channel or a chat to send the test notification to.",
        ),
        (
            json!({ "channelId": "  " }),
            "Please choose a channel or a chat to send the test notification to.",
        ),
        (
            json!({ "channelId": 12 }),
            "Please choose a channel or a chat to send the test notification to.",
        ),
        (
            json!({ "channelId": "C0/../x" }),
            "The Slack channel id is not valid.",
        ),
    ] {
        let refused = post_json(&router, "/api/slack/channels/test", &admin_headers, &body).await?;
        assert_eq!(
            (refused.status, message_of(&refused)?),
            (StatusCode::BAD_REQUEST, json!(said)),
            "{body}"
        );
    }
    assert!(calls_of(&calls, "chat.postMessage").is_empty());
    assert_eq!(test_logs(&pool, project).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_token_slack_refuses_is_said_in_oneuptimes_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let calls: Calls = Arc::default();
    let router = platform(&pool, &fake_slack(Arc::clone(&calls)).await?);
    let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
    seed_project(&pool, project, admin).await?;
    let (project_id, admin_id) = (project.to_string(), admin.to_string());
    let admin_headers = user_headers(&admin_id, &project_id);
    connect(
        &pool,
        project,
        "T0ACME",
        "xoxb-revoked",
        json!({ "teamId": "T0ACME", "teamName": "Acme", "botUserId": "U0BOT", "enterpriseId": "" }),
    )
    .await?;
    for route in ["/api/slack/channels", "/api/slack/get-all-channels"] {
        let refused = get(&router, route, &admin_headers).await?;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{route}");
        let said = message_of(&refused)?;
        assert!(
            said.as_str()
                .is_some_and(|said| said.contains("invalid_auth")),
            "{route}: {said}"
        );
    }
    // Nothing is kept of a listing Slack refused.
    assert_eq!(misc_data(&pool, project).await?.get("channelCache"), None);
    // Recorded as part of no organization: Slack is not asked.
    let described = get(&router, "/api/slack/workspaces", &admin_headers).await?;
    assert_eq!(described.json()?["isInOrganization"], json!(false));
    assert!(calls_of(&calls, "auth.test").is_empty());
    Ok(())
}

#[tokio::test]
async fn whether_a_workspace_is_part_of_an_organization() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let calls: Calls = Arc::default();
    let router = platform(&pool, &fake_slack(Arc::clone(&calls)).await?);
    let mut described: HashMap<&str, (Value, Value)> = HashMap::new();
    for (case, token, misc) in [
        (
            "recorded",
            "xoxb-recorded",
            json!({ "teamId": "T4", "teamName": "East", "botUserId": "U0BOT", "enterpriseId": "E4", "enterpriseName": "Acme Group" }),
        ),
        (
            "asked",
            "xoxb-in-organization",
            json!({ "teamId": "T5", "teamName": "East", "botUserId": "U0BOT" }),
        ),
        (
            "unanswered",
            "xoxb-inactive",
            json!({ "teamId": "T6", "teamName": "East", "botUserId": "U0BOT" }),
        ),
    ] {
        let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
        seed_project(&pool, project, admin).await?;
        connect(&pool, project, "T0EAST", token, misc).await?;
        let (project_id, admin_id) = (project.to_string(), admin.to_string());
        let answer = get(
            &router,
            "/api/slack/workspaces",
            &user_headers(&admin_id, &project_id),
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK, "{case}: {}", answer.text()?);
        described.insert(case, (answer.json()?, misc_data(&pool, project).await?));
    }
    let (recorded, _) = &described["recorded"];
    assert_eq!(
        recorded,
        &json!({
            "isOrganization": false,
            "isInOrganization": true,
            "organizationName": "Acme Group",
            "workspaces": [],
            "defaultWorkspaceId": null,
            "removedWorkspaces": [],
        })
    );
    let (asked, kept) = &described["asked"];
    assert_eq!(asked["isInOrganization"], json!(true));
    assert_eq!(kept["enterpriseId"], json!("E5"));
    let (unanswered, kept) = &described["unanswered"];
    assert_eq!(unanswered["isInOrganization"], json!(false));
    assert_eq!(kept.get("enterpriseId"), None);
    assert_eq!(
        calls_of(&calls, "auth.test")
            .iter()
            .map(|call| call.token.as_str())
            .collect::<Vec<_>>(),
        vec!["xoxb-in-organization", "xoxb-inactive"]
    );
    Ok(())
}

#[tokio::test]
async fn the_slack_page_of_a_project_connected_to_a_whole_organization() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let calls: Calls = Arc::default();
    let router = platform(&pool, &fake_slack(Arc::clone(&calls)).await?);
    let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
    seed_project(&pool, project, admin).await?;
    let (project_id, admin_id) = (project.to_string(), admin.to_string());
    let admin_headers = user_headers(&admin_id, &project_id);
    // As Node stored OneUptime installed for a whole Slack Enterprise organization.
    connect(
        &pool,
        project,
        "E1",
        "xoxb-organization",
        json!({
            "teamId": "E1",
            "teamName": "Acme Group",
            "botUserId": "U0BOT",
            "isEnterpriseInstall": true,
            "enterpriseId": "E1",
            "enterpriseName": "Acme Group",
            "workspaces": [
                { "id": "T2", "name": "West" },
                { "id": "T1", "name": "East" },
                { "id": "T3", "name": "Lab" },
            ],
            "workspacesReadAt": chrono::Utc::now().to_rfc3339(),
            "defaultWorkspaceId": "T1",
            "removedWorkspaces": [{ "id": "T9", "name": "Old" }],
        }),
    )
    .await?;

    // The workspace card: the organization, its workspaces with the default
    // first, and those OneUptime was removed from.
    let described = get(&router, "/api/slack/workspaces", &admin_headers).await?;
    assert_eq!(described.status, StatusCode::OK, "{}", described.text()?);
    assert_eq!(
        described.json()?,
        json!({
            "isOrganization": true,
            "isInOrganization": true,
            "organizationName": "Acme Group",
            "workspaces": [
                { "id": "T1", "name": "East" },
                { "id": "T3", "name": "Lab" },
                { "id": "T2", "name": "West" },
            ],
            "defaultWorkspaceId": "T1",
            "removedWorkspaces": [{ "id": "T9", "name": "Old" }],
        })
    );
    assert!(calls_of(&calls, "auth.test").is_empty());

    // The channels card: each workspace's channels, read with the
    // organization's token in each workspace, the default first; one Slack
    // will not list leaves the others'.
    let listed = get(&router, "/api/slack/channels", &admin_headers).await?;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.text()?);
    assert_eq!(
        listed.json()?,
        json!({
            "channels": [
                { "id": "C2ALERTS", "name": "alerts", "teamId": "T2", "workspaceName": "West" },
                { "id": "C1GENERAL", "name": "general", "teamId": "T1", "workspaceName": "East" },
                { "id": "C1OPS", "name": "ops", "teamId": "T1", "workspaceName": "East" },
                { "id": "C2OPS", "name": "ops", "teamId": "T2", "workspaceName": "West" },
            ],
            "organizationName": "Acme Group",
        })
    );
    let listings = calls_of(&calls, "conversations.list");
    assert_eq!(
        listings
            .iter()
            .map(|call| (call.token.as_str(), param(call, "team_id")))
            .collect::<Vec<_>>(),
        vec![
            ("xoxb-organization", Some("T1")),
            ("xoxb-organization", Some("T3")),
            ("xoxb-organization", Some("T2")),
        ]
    );
    // Kept by name with their workspace: the default's where names meet.
    let cache = json!({
        "alerts": { "id": "C2ALERTS", "name": "alerts", "workspaceType": "Slack", "teamId": "T2" },
        "general": { "id": "C1GENERAL", "name": "general", "workspaceType": "Slack", "teamId": "T1" },
        "ops": { "id": "C1OPS", "name": "ops", "workspaceType": "Slack", "teamId": "T1" },
    });
    assert_eq!(
        without_times(&misc_data(&pool, project).await?["channelCache"])?,
        cache
    );

    // The editor saves names and ids: a channel kept keeps its workspace.
    let saved = put(
        &router,
        "/api/slack/channel-cache",
        &admin_headers,
        &json!({ "channels": { "alerts": "C2ALERTS", "ops": "C1OPS", "new": "C3NEW" } }),
    )
    .await?;
    assert_eq!(saved.status, StatusCode::OK, "{}", saved.text()?);
    assert_eq!(
        without_times(&saved.json()?["channelCache"])?,
        json!({
            "alerts": { "id": "C2ALERTS", "name": "alerts" },
            "new": { "id": "C3NEW", "name": "new" },
            "ops": { "id": "C1OPS", "name": "ops" },
        })
    );
    assert_eq!(
        without_times(&misc_data(&pool, project).await?["channelCache"])?,
        json!({
            "alerts": { "id": "C2ALERTS", "name": "alerts", "teamId": "T2" },
            "new": { "id": "C3NEW", "name": "new" },
            "ops": { "id": "C1OPS", "name": "ops", "teamId": "T1" },
        })
    );

    // Make default: another workspace OneUptime was added to becomes the
    // default, and the channels kept as another workspace's are let go.
    let made = put(
        &router,
        "/api/slack/default-workspace",
        &admin_headers,
        &json!({ "workspaceId": " T2 " }),
    )
    .await?;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text()?);
    assert_eq!(
        made.json()?,
        json!({
            "isOrganization": true,
            "isInOrganization": true,
            "organizationName": "Acme Group",
            "workspaces": [
                { "id": "T2", "name": "West" },
                { "id": "T1", "name": "East" },
                { "id": "T3", "name": "Lab" },
            ],
            "defaultWorkspaceId": "T2",
            "removedWorkspaces": [{ "id": "T9", "name": "Old" }],
        })
    );
    let stored = misc_data(&pool, project).await?;
    assert_eq!(stored["defaultWorkspaceId"], json!("T2"));
    assert_eq!(
        without_times(&stored["channelCache"])?,
        json!({
            "alerts": { "id": "C2ALERTS", "name": "alerts", "teamId": "T2" },
            "new": { "id": "C3NEW", "name": "new" },
        })
    );
    assert_eq!(stored["isEnterpriseInstall"], json!(true));

    // A workspace OneUptime is no longer added to is refused, and the default stays.
    let refused = put(
        &router,
        "/api/slack/default-workspace",
        &admin_headers,
        &json!({ "workspaceId": "T9" }),
    )
    .await?;
    assert_eq!(
        (refused.status, message_of(&refused)?),
        (
            StatusCode::BAD_REQUEST,
            json!("OneUptime is not added to this Slack workspace. Add it to the workspace in Slack's organization settings first.")
        )
    );
    assert_eq!(
        misc_data(&pool, project).await?["defaultWorkspaceId"],
        json!("T2")
    );

    // No workspace Slack will list: what Slack refused with.
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken" SET "authToken" = $2 WHERE "projectId" = $1"#,
    )
    .bind(project)
    .bind(ou_crypto::encrypt(
        "xoxb-organization-gone",
        &PlatformConfig::default().encryption_secret,
    ))
    .execute(&pool)
    .await?;
    let refused = get(&router, "/api/slack/channels", &admin_headers).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let said = message_of(&refused)?;
    assert!(
        said.as_str()
            .is_some_and(|said| said.contains("team_not_found")),
        "{said}"
    );
    Ok(())
}

/// Issue #14738: `GET /api/slack/workspaces` skips `auth.teams.list` while fresh (<10m),
/// refreshes when `?refresh=true` or when `workspacesReadAt` is older than 10m, and
/// `PUT /api/slack/default-workspace` refreshes once when given a newly-added workspace.
#[tokio::test]
async fn slack_workspaces_and_default_workspace_refresh_from_slack() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let calls: Calls = Arc::default();
    let router = platform(&pool, &fake_slack(Arc::clone(&calls)).await?);
    let (project, admin) = (Uuid::new_v4(), Uuid::new_v4());
    seed_project(&pool, project, admin).await?;
    let (project_id, admin_id) = (project.to_string(), admin.to_string());
    let admin_headers = user_headers(&admin_id, &project_id);

    connect(
        &pool,
        project,
        "E1",
        "xoxb-organization-refresh",
        json!({
            "teamId": "E1",
            "teamName": "Acme Group",
            "botUserId": "U0BOT",
            "isEnterpriseInstall": true,
            "enterpriseId": "E1",
            "enterpriseName": "Acme Group",
            "workspaces": [
                { "id": "T1", "name": "East" },
                { "id": "T2", "name": "West" }
            ],
            "workspacesReadAt": chrono::Utc::now().to_rfc3339(),
            "defaultWorkspaceId": "T1"
        }),
    )
    .await?;

    // Fresh (<10m) without ?refresh=true: does NOT call auth.teams.list.
    let fresh = get(&router, "/api/slack/workspaces", &admin_headers).await?;
    assert_eq!(fresh.status, StatusCode::OK);
    assert!(calls_of(&calls, "auth.teams.list").is_empty());

    // ?refresh=true forces auth.teams.list -> adds T4, records removed T2!
    let forced = get(
        &router,
        "/api/slack/workspaces?refresh=true",
        &admin_headers,
    )
    .await?;
    assert_eq!(forced.status, StatusCode::OK, "{}", forced.text()?);
    assert_eq!(calls_of(&calls, "auth.teams.list").len(), 1);
    assert_eq!(
        forced.json()?,
        json!({
            "isOrganization": true,
            "isInOrganization": true,
            "organizationName": "Acme Group",
            "workspaces": [
                { "id": "T1", "name": "East" },
                { "id": "T4", "name": "North" }
            ],
            "defaultWorkspaceId": "T1",
            "removedWorkspaces": [
                { "id": "T2", "name": "West" }
            ]
        })
    );

    // Reset stored workspaces to [T1] with a fresh timestamp, then PUT /slack/default-workspace
    // with newly-added T4 -> refreshes once from Slack and succeeds!
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = "miscData" || jsonb_build_object(
               'workspaces', jsonb_build_array(jsonb_build_object('id', 'T1', 'name', 'East')),
               'workspacesReadAt', $2::text
           )
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(project)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&pool)
    .await?;
    forget(&calls);

    let set_new = put(
        &router,
        "/api/slack/default-workspace",
        &admin_headers,
        &json!({ "workspaceId": "T4" }),
    )
    .await?;
    assert_eq!(set_new.status, StatusCode::OK, "{}", set_new.text()?);
    assert_eq!(calls_of(&calls, "auth.teams.list").len(), 1);
    assert_eq!(set_new.json()?["defaultWorkspaceId"], json!("T4"));

    // Mark workspacesReadAt > 10 minutes old -> plain GET /api/slack/workspaces refreshes automatically!
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = "miscData" || jsonb_build_object('workspacesReadAt', $2::text)
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(project)
    .bind((chrono::Utc::now() - chrono::Duration::minutes(15)).to_rfc3339())
    .execute(&pool)
    .await?;
    forget(&calls);

    let stale = get(&router, "/api/slack/workspaces", &admin_headers).await?;
    assert_eq!(stale.status, StatusCode::OK);
    assert_eq!(calls_of(&calls, "auth.teams.list").len(), 1);
    Ok(())
}
