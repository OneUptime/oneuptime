//! Asking a project's members to connect their Slack or Microsoft Teams
//! accounts (#14510, Node's `WorkspaceAskToConnect`), against local fakes of
//! Slack's Web API and the Bot Framework, and a real PostgreSQL: whoever is
//! not connected and was not asked lately is looked up by email and sent the
//! bot's direct message with a Connect button to their own settings; whoever
//! is not found is named; the run is kept under Node's cache keys as it goes,
//! and its lock is given back; a second ask while one runs is refused, and so
//! is an ask of a workspace the project is not connected to.

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_ask_to_connect::{
    run_key, AskError, AskWorkspace, WorkspaceAskToConnect, ALREADY_ASKING_MESSAGE,
    ASKED_NAMESPACE, LOCK_NAMESPACE, RUN_NAMESPACE,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a fake was asked: the method or path, and the body.
#[derive(Default)]
struct Calls(Mutex<Vec<(String, Value)>>);

impl Calls {
    fn of(&self, name: &str) -> Vec<Value> {
        self.0
            .lock()
            .iter()
            .filter(|(called, _)| called == name)
            .map(|(_, body)| body.clone())
            .collect()
    }
}

/// The fake Slack: who has which email, and every call.
struct FakeSlack {
    calls: Calls,
    /// email -> (id, is_bot)
    people: HashMap<String, (String, bool)>,
}

async fn slack_method(
    State(fake): State<Arc<FakeSlack>>,
    Path(method): Path<String>,
    body: Bytes,
) -> axum::response::Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
                .collect::<Map<String, Value>>(),
        )
    });
    fake.calls.0.lock().push((method.clone(), parsed.clone()));
    let user = |email: &str, id: &str, is_bot: bool| json!({ "id": id, "name": email, "is_bot": is_bot, "deleted": false, "profile": { "email": email, "real_name": email } });
    match method.as_str() {
        "users.lookupByEmail" => {
            let email = parsed["email"].as_str().unwrap_or_default().to_lowercase();
            match fake.people.get(&email) {
                Some((id, is_bot)) => {
                    Json(json!({ "ok": true, "user": user(&email, id, *is_bot) }))
                }
                None => Json(json!({ "ok": false, "error": "users_not_found" })),
            }
            .into_response()
        }
        "users.list" => {
            let members: Vec<Value> = fake
                .people
                .iter()
                .map(|(email, (id, is_bot))| user(email, id, *is_bot))
                .collect();
            Json(json!({ "ok": true, "members": members, "response_metadata": { "next_cursor": "" } }))
                .into_response()
        }
        "chat.postMessage" => {
            Json(json!({ "ok": true, "ts": "1700000000.000100", "channel": "D0123" }))
                .into_response()
        }
        _ => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "unknown_method" })),
        )
            .into_response(),
    }
}

/// The fake Bot Framework: a team's roster, conversations and activities.
struct FakeBotFramework {
    calls: Calls,
    roster: Vec<Value>,
}

async fn roster(
    State(fake): State<Arc<FakeBotFramework>>,
    Path(thread): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> axum::response::Response {
    fake.calls.0.lock().push((
        format!("pagedmembers:{thread}"),
        json!({ "pageSize": query.get("pageSize") }),
    ));
    Json(json!({ "members": fake.roster })).into_response()
}

async fn conversations(
    State(fake): State<Arc<FakeBotFramework>>,
    body: Bytes,
) -> axum::response::Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.calls
        .0
        .lock()
        .push(("createConversation".to_string(), parsed));
    Json(json!({ "id": "a:personal-chat-1" })).into_response()
}

async fn activities(
    State(fake): State<Arc<FakeBotFramework>>,
    Path(conversation): Path<String>,
    body: Bytes,
) -> axum::response::Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    fake.calls
        .0
        .lock()
        .push((format!("activities:{conversation}"), parsed));
    Json(json!({ "id": "activity-1" })).into_response()
}

async fn serve(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

fn service_of(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "ask-to-connect-test-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

struct Project {
    id: Uuid,
    team_id: Uuid,
}

async fn project(pool: &PgPool) -> Result<Project, sqlx::Error> {
    let id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Payments', $2, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(format!("payments-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Everyone', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(id)
    .bind(format!("everyone-{}", team_id.simple()))
    .execute(pool)
    .await?;
    Ok(Project { id, team_id })
}

/// A member of the project.
async fn member(
    pool: &PgPool,
    project: &Project,
    name: &str,
    email: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(email)
    .bind(name)
    .bind(format!("user-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(project.team_id)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The project's connection to a workspace, written as the connect flow writes it.
async fn connect(
    service: &PgService,
    project: &Project,
    workspace_type: &str,
    workspace_project_id: &str,
    misc_data: Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
    let mut row = Map::new();
    row.insert("projectId".to_owned(), json!(project.id.to_string()));
    row.insert("workspaceType".to_owned(), json!(workspace_type));
    row.insert("workspaceProjectId".to_owned(), json!(workspace_project_id));
    row.insert("authToken".to_owned(), json!("xoxb-ask-token"));
    row.insert("miscData".to_owned(), misc_data);
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(())
}

async fn connected_account(
    pool: &PgPool,
    project: &Project,
    user_id: Uuid,
    workspace_type: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'U_CONNECTED', 'xoxp-user', '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(user_id)
    .bind(workspace_type)
    .execute(pool)
    .await
    .map(|_| ())
}

fn caches() -> (
    Arc<dyn CacheBackend>,
    Arc<dyn AtomicCacheBackend>,
    Arc<LocalCacheBackend>,
) {
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    (cache.clone(), cache.clone(), cache)
}

async fn run_of(cache: &LocalCacheBackend, key: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let stored = cache
        .get(&format!("{RUN_NAMESPACE}-{key}"))
        .await?
        .ok_or("the run is kept")?;
    Ok(serde_json::from_str(&stored)?)
}

#[tokio::test]
async fn slack_members_who_are_not_connected_are_found_and_messaged_once() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service_of(&pool);
    let project = project(&pool).await?;
    let admin = member(&pool, &project, "Ada Admin", "ada@example.com").await?;
    connected_account(&pool, &project, admin, "Slack").await?;
    let bea = member(&pool, &project, "Bea Found", "bea@example.com").await?;
    member(&pool, &project, "Cal Missing", "cal@example.com").await?;
    member(&pool, &project, "Dee Bot", "dee@example.com").await?;
    connect(
        &service,
        &project,
        "Slack",
        "T0123",
        json!({ "teamId": "T0123" }),
    )
    .await?;

    let fake = Arc::new(FakeSlack {
        calls: Calls::default(),
        people: HashMap::from([
            ("bea@example.com".to_string(), ("U_BEA".to_string(), false)),
            ("dee@example.com".to_string(), ("U_DEE".to_string(), true)),
        ]),
    });
    let base = serve(
        Router::new()
            .route("/api/{method}", post(slack_method))
            .with_state(Arc::clone(&fake)),
    )
    .await?;
    let (cache, atomic, local) = caches();
    let asker = WorkspaceAskToConnect::new(pool.clone(), Arc::clone(&service), cache, atomic)
        .with_slack_client(SlackClient::new(format!("{base}/api"), false))
        .with_dashboard_url(Some("https://oneuptime.example.com/dashboard".to_string()))
        .with_waits(Duration::ZERO, Duration::ZERO);

    let (status, run) = asker.start(project.id, AskWorkspace::Slack, admin).await?;
    let started = status.to_json();
    assert_eq!(started["memberCount"], json!(4));
    assert_eq!(started["connectedCount"], json!(1));
    assert_eq!(started["run"]["state"], json!("asking"));
    assert_eq!(started["run"]["toAskCount"], json!(3));
    assert_eq!(started["run"]["askedByName"], json!("Ada Admin"));
    run.ok_or("asking goes on after the answer")?.await?;

    let key = run_key(project.id, AskWorkspace::Slack);
    let finished = run_of(&local, &key).await?;
    assert_eq!(finished["state"], json!("done"));
    assert_eq!(finished["askedCount"], json!(1));
    assert_eq!(
        finished["notFoundCount"],
        json!(2),
        "a bot is nobody to ask"
    );
    assert_eq!(finished["failedCount"], json!(0));
    assert_eq!(finished["notFoundNames"], json!(["Cal Missing", "Dee Bot"]));
    assert!(finished["finishedAt"].is_string());
    assert_eq!(
        local.get(&format!("{LOCK_NAMESPACE}-{key}")).await?,
        None,
        "the lock is given back"
    );
    let bea_key = format!("{ASKED_NAMESPACE}-{key}:{}", bea.to_string().to_lowercase());
    assert!(
        local.get(&bea_key).await?.is_some(),
        "Bea is remembered as asked"
    );

    let lookups = fake.calls.of("users.lookupByEmail");
    assert_eq!(lookups.len(), 3);
    let messages = fake.calls.of("chat.postMessage");
    assert_eq!(messages.len(), 1);
    let message = &messages[0];
    assert_eq!(message["channel"], json!("U_BEA"));
    assert_eq!(
        message["text"],
        json!("You're asked to connect your Slack account to OneUptime.")
    );
    let blocks = message["blocks"].as_array().ok_or("blocks")?;
    assert_eq!(blocks.len(), 4);
    assert_eq!(
        blocks[0]["text"]["text"],
        json!("👋 *Ada Admin* asks you to connect your Slack account to OneUptime in the *Payments* project.")
    );
    let button = &blocks[3]["elements"][0];
    assert_eq!(button["text"]["text"], json!("Connect Slack account"));
    assert_eq!(button["action_id"], json!("ConnectSlackAccount"));
    assert_eq!(button["style"], json!("primary"));
    assert_eq!(
        button["url"],
        json!(format!(
            "https://oneuptime.example.com/dashboard/{}/user-settings/slack-integration?connectAccount=true",
            project.id
        ))
    );

    // Asked again at once: Bea was asked lately, the others are looked for again.
    let (again, run) = asker.start(project.id, AskWorkspace::Slack, admin).await?;
    assert_eq!(again.to_json()["run"]["toAskCount"], json!(2));
    run.ok_or("asking")?.await?;
    assert_eq!(
        fake.calls.of("chat.postMessage").len(),
        1,
        "nobody is messaged twice"
    );
    Ok(())
}

#[tokio::test]
async fn an_ask_while_one_runs_or_of_a_workspace_not_connected_is_refused() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service_of(&pool);
    let project = project(&pool).await?;
    let admin = member(&pool, &project, "Ada Admin", "ada@example.com").await?;
    let (cache, atomic, local) = caches();
    let asker = WorkspaceAskToConnect::new(pool.clone(), Arc::clone(&service), cache, atomic)
        .with_waits(Duration::ZERO, Duration::ZERO);

    match asker
        .start(project.id, AskWorkspace::MicrosoftTeams, admin)
        .await
    {
        Err(AskError::Refused(message)) => assert_eq!(
            message,
            "Microsoft Teams is not connected to this project. Connect it first."
        ),
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }

    connect(&service, &project, "Slack", "T0123", json!({})).await?;
    let key = run_key(project.id, AskWorkspace::Slack);
    local
        .set(
            &format!("{LOCK_NAMESPACE}-{key}"),
            "another-server".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    match asker.start(project.id, AskWorkspace::Slack, admin).await {
        Err(AskError::Refused(message)) => assert_eq!(message, ALREADY_ASKING_MESSAGE),
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    assert_eq!(
        local
            .get(&format!("{LOCK_NAMESPACE}-{key}"))
            .await?
            .as_deref(),
        Some("another-server"),
        "another server's lock is left alone"
    );

    // Everybody connected: done at once, nobody asked, the lock given back.
    local.delete(&format!("{LOCK_NAMESPACE}-{key}")).await?;
    connected_account(&pool, &project, admin, "Slack").await?;
    let (status, run) = asker.start(project.id, AskWorkspace::Slack, admin).await?;
    assert!(run.is_none());
    assert_eq!(status.to_json()["run"]["state"], json!("done"));
    assert_eq!(local.get(&format!("{LOCK_NAMESPACE}-{key}")).await?, None);
    Ok(())
}

#[tokio::test]
async fn microsoft_teams_members_are_found_in_installed_teams_and_messaged_by_the_bot() -> TestResult
{
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service_of(&pool);
    let project = project(&pool).await?;
    let admin = member(&pool, &project, "Ada Admin", "ada@example.com").await?;
    member(&pool, &project, "Bea Found", "Bea@Example.com").await?;

    let fake = Arc::new(FakeBotFramework {
        calls: Calls::default(),
        roster: vec![
            json!({ "id": "29:bea", "aadObjectId": "aad-bea", "email": "", "userPrincipalName": "bea@example.com", "name": "Bea" }),
            json!({ "id": "29:nobody", "email": "nobody@example.com" }),
        ],
    });
    let base = serve(
        Router::new()
            .route("/v3/conversations/{thread}/pagedmembers", get(roster))
            .route("/v3/conversations", post(conversations))
            .route(
                "/v3/conversations/{conversation}/activities",
                post(activities),
            )
            .with_state(Arc::clone(&fake)),
    )
    .await?;
    connect(
        &service,
        &project,
        "MicrosoftTeams",
        "tenant-1",
        json!({
            "installedTeams": {
                "group-1": {
                    "id": "group-1",
                    "graphTeamId": "group-1",
                    "teamsThreadId": "19:team@thread.tacv2",
                    "serviceUrl": base,
                }
            }
        }),
    )
    .await?;
    let (cache, atomic, local) = caches();
    let asker = WorkspaceAskToConnect::new(pool.clone(), Arc::clone(&service), cache, atomic)
        .with_teams_client(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        ))
        .with_teams_app_client_id(Some("app-client-id".to_string()))
        .with_dashboard_url(Some("https://oneuptime.example.com/dashboard".to_string()))
        .with_waits(Duration::ZERO, Duration::ZERO);

    let (_, run) = asker
        .start(project.id, AskWorkspace::MicrosoftTeams, admin)
        .await?;
    run.ok_or("asking")?.await?;

    let finished = run_of(&local, &run_key(project.id, AskWorkspace::MicrosoftTeams)).await?;
    assert_eq!(finished["askedCount"], json!(1), "{finished}");
    assert_eq!(
        finished["notFoundCount"],
        json!(1),
        "the admin is not in the roster"
    );
    assert_eq!(fake.calls.of("pagedmembers:19:team@thread.tacv2").len(), 1);
    let created = fake.calls.of("createConversation");
    assert_eq!(created.len(), 1);
    assert_eq!(created[0]["bot"]["id"], json!("28:app-client-id"));
    assert_eq!(created[0]["members"][0]["id"], json!("aad-bea"));
    assert_eq!(created[0]["channelData"]["tenant"]["id"], json!("tenant-1"));
    let posted = fake.calls.of("activities:a:personal-chat-1");
    assert_eq!(posted.len(), 1);
    let card = posted[0].to_string();
    assert!(card.contains("Action.OpenUrl"), "{card}");
    assert!(card.contains(&format!(
        "https://oneuptime.example.com/dashboard/{}/user-settings/microsoft-teams-integration?connectAccount=true",
        project.id
    )));
    assert!(card.contains("Connect Microsoft Teams account"));
    Ok(())
}
