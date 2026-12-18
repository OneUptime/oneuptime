//! Whom a line in a workspace names and mentions, and how each workspace shows its moments
//! (Node's `WorkspaceUtil.getUserStringForWorkspace`, `WorkspaceMentions` and
//! `WorkspaceMessageTime`): somebody is called by the account they connected there, the line
//! mentions them by it and nobody else by a name they typed, and a moment is the date Slack
//! draws, or words in UTC where nothing draws one.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessaging, WorkspaceRecord, WorkspaceType,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::model_hooks::register_model_hooks;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_people::mention;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Every request the workspaces got, as (method, body).
type Requests = Arc<Mutex<Vec<(String, Value)>>>;

const MATTERMOST_ACCOUNT: &str = "abcdefghijklmnopqrstuvwxyz";
/// The Mattermost team the project is connected to, and its "on-call" channel.
const MATTERMOST_TEAM: &str = "teamteamteamteamteamteam01";
const MATTERMOST_CHANNEL: &str = "oncalloncalloncalloncall01";

/// A Slack and a Mattermost in one server, which take every message; Slack calls each of its
/// members "ana.lee", and each has a channel called "on-call".
async fn start_workspaces() -> TestResult<(String, Requests)> {
    let requests: Requests = Arc::new(Mutex::new(Vec::new()));
    async fn slack(
        Path(method): Path<String>,
        State(requests): State<Requests>,
        body: Bytes,
    ) -> Json<Value> {
        let said =
            serde_json::from_slice(&body).unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
        requests.lock().push((method, said));
        Json(json!({
            "ok": true,
            "ts": "1700000000.000100",
            "user": { "name": "ana.lee" },
            "channels": [{ "id": "C_ON_CALL", "name": "on-call" }],
        }))
    }
    async fn mattermost_channel(Path((team, name)): Path<(String, String)>) -> Json<Value> {
        Json(json!({ "id": MATTERMOST_CHANNEL, "name": name, "team_id": team, "type": "O" }))
    }
    async fn mattermost(State(requests): State<Requests>, Json(said): Json<Value>) -> Json<Value> {
        requests.lock().push(("posts".to_string(), said));
        Json(json!({ "id": "postpostpostpostpostpost01" }))
    }
    let app = Router::new()
        .route("/api/{method}", post(slack))
        .route("/api/v4/posts", post(mattermost))
        .route(
            "/api/v4/teams/{team}/channels/name/{name}",
            get(mattermost_channel),
        )
        .with_state(Arc::clone(&requests));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}"), requests))
}

/// One record of `table`, written the way the product writes it.
async fn add(service: &PgService, table: &str, data: Value) -> TestResult {
    let data: Map<String, Value> = data.as_object().cloned().unwrap_or_default();
    service
        .create(
            find_table(table).ok_or("the table")?,
            data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(())
}

async fn exec(pool: &PgPool, sql: &'static str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sql);
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

#[tokio::test]
async fn a_line_calls_and_mentions_somebody_by_the_account_they_connected_there() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (url, requests) = start_workspaces().await?;
    let mut hooks = ou_db_pg::PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "workspace-people-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    // A project connected to Slack and Mattermost, with a policy that posts to a channel of
    // each; Ana connected both of her accounts, and Bob none.
    let (project, policy, ana, bob) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    exec(&pool, r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#, &[project]).await?;
    exec(&pool, r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Payments', 'payments-' || $1::text, NOW(), NOW(), 1)"#, &[policy, project]).await?;
    exec(&pool, r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, 'ana-' || $1::text || '@example.com', 'Ana', 'ana-' || $1::text, NOW(), NOW(), 1), ($2, 'bob-' || $2::text || '@example.com', 'Bob', 'bob-' || $2::text, NOW(), NOW(), 1)"#, &[ana, bob]).await?;
    let mattermost_token =
        json!({ "serverUrl": url, "accessToken": "mm-token", "teamId": MATTERMOST_TEAM })
            .to_string();
    for (workspace, token, misc) in [
        ("Slack", "xoxb-acme", json!({ "botUserId": "U_ONEUPTIME" })),
        ("Mattermost", mattermost_token.as_str(), json!({})),
    ] {
        add(
            &service,
            "WorkspaceProjectAuthToken",
            json!({
                "projectId": project.to_string(),
                "workspaceType": workspace,
                "workspaceProjectId": "T_ACME",
                "authToken": token,
                "miscData": misc,
            }),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "projectId", "name", "eventType",
                   "workspaceType", "notificationRule", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'On-Call Duty Policy', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(workspace)
        .bind(json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "on-call" }))
        .execute(&pool)
        .await?;
    }
    for (workspace, account, misc) in [
        ("Slack", "U0123ANA", json!({ "userId": "U0123ANA" })),
        (
            "Mattermost",
            MATTERMOST_ACCOUNT,
            json!({ "username": "ana" }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "projectId", "userId", "workspaceType",
                   "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, 'token', $6, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(ana)
        .bind(workspace)
        .bind(account)
        .bind(misc)
        .execute(&pool)
        .await?;
    }
    let messaging =
        LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://oneuptime.test")
            .with_slack_client(SlackClient::new(format!("{url}/api"), false))
            .with_ssrf_policy(SsrfPolicy {
                allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
                ..SsrfPolicy::default()
            });
    let project_id = project.to_string();

    let mut connected = messaging.connected_workspaces(&project_id).await;
    connected.sort_by_key(|workspace| workspace.as_str());
    assert_eq!(
        connected,
        vec![WorkspaceType::Mattermost, WorkspaceType::Slack]
    );
    assert!(messaging
        .connected_workspaces(&Uuid::new_v4().to_string())
        .await
        .is_empty());

    // Slack says what it calls Ana, and is asked once; Mattermost's name was stored.
    let mut names = Vec::new();
    for workspace in [
        WorkspaceType::Slack,
        WorkspaceType::Slack,
        WorkspaceType::Mattermost,
    ] {
        let account = messaging
            .account_in_workspace(&project_id, &ana.to_string(), workspace)
            .await
            .ok_or("Ana connected her account")?;
        names.push((account.id, account.name));
    }
    let of = |id: &str, name: &str| (id.to_string(), Some(name.to_string()));
    assert_eq!(
        names,
        vec![
            of("U0123ANA", "ana.lee"),
            of("U0123ANA", "ana.lee"),
            of(MATTERMOST_ACCOUNT, "ana"),
        ]
    );
    assert_eq!(
        std::mem::take(&mut *requests.lock()),
        vec![("users.info".to_string(), json!("user=U0123ANA"))]
    );
    // Bob connected none, and Ana none in Teams.
    for (user, workspace) in [
        (bob, WorkspaceType::Slack),
        (bob, WorkspaceType::Mattermost),
        (ana, WorkspaceType::MicrosoftTeams),
    ] {
        assert_eq!(
            messaging
                .account_in_workspace(&project_id, &user.to_string(), workspace)
                .await,
            None
        );
    }

    // A line that mentions Ana, names somebody who calls themselves "@channel", and says when.
    let line = |ana: &str| {
        format!("📞 {ana} is now on call until {{{{DATE(2026-12-18T16:50:07Z, SHORT)}}}} at {{{{TIME(2026-12-18T16:50:07Z)}}}}, then @channel \\<!here\\>.")
    };
    let in_slack = mention(WorkspaceType::Slack, "U0123ANA", "Ana").ok_or("a Slack mention")?;
    let in_mattermost = mention(WorkspaceType::Mattermost, MATTERMOST_ACCOUNT, "ana")
        .ok_or("a Mattermost mention")?;
    let record = WorkspaceRecord::new(
        project_id,
        WorkspaceEventType::OnCallDutyPolicy,
        policy.to_string(),
    );
    let mut message = WorkspaceMessage::new(record, line("Ana"));
    message.markdown_by_workspace_type = vec![
        (WorkspaceType::Slack, line(&in_slack.text)),
        (WorkspaceType::Mattermost, line(&in_mattermost.text)),
    ];
    message.mentions_by_workspace_type = vec![
        (WorkspaceType::Slack, vec![in_slack]),
        (WorkspaceType::Mattermost, vec![in_mattermost]),
    ];
    assert_eq!(messaging.post_message(&message).await.len(), 2);

    let posted = std::mem::take(&mut *requests.lock());
    let sent = |method: &str| {
        posted
            .iter()
            .find(|(sent, _)| sent == method)
            .map(|(_, body)| body.clone())
            .ok_or_else(|| format!("no {method} in {posted:?}"))
    };
    let slack = sent("chat.postMessage")?;
    assert_eq!(slack["channel"], json!("C_ON_CALL"));
    // Slack mentions her and draws the moment; a typed name is text, and a typed `<!here>` is
    // broken by a word joiner, so Slack reads no mention in it (`neutralizeChatControlSequences`).
    assert_eq!(
        slack["blocks"][0]["text"]["text"],
        json!("📞 <@U0123ANA> is now on call until <!date^1797612607^{date_short_pretty}|2026-12-18> at <!date^1797612607^{time}|16:50 UTC>, then @channel &lt;\u{2060}!here&gt;."),
        "{slack}"
    );
    // Beside the blocks, for a notification of them (`WorkspaceNotificationText`): her Slack
    // account, and the moment in UTC, which nothing draws there.
    let fallback = slack["text"].as_str().unwrap_or_default();
    assert!(
        fallback.starts_with("📞 ")
            && fallback.contains("@U0123ANA")
            && fallback.contains(" is now on call until 2026-12-18 at 16:50 UTC"),
        "{fallback}"
    );
    let mattermost = sent("posts")?;
    assert_eq!(mattermost["channel_id"], json!(MATTERMOST_CHANNEL));
    assert_eq!(
        mattermost["message"],
        json!("📞 @ana is now on call until 2026-12-18 at 16:50 UTC, then @\u{2060}channel \\<!here\\>."),
        "{mattermost}"
    );

    // The log names her, with no workspace's way of writing it.
    let logged: Vec<String> = sqlx::query_scalar(
        r#"SELECT "message" FROM "WorkspaceNotificationLog" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(logged.len(), 2, "{logged:?}");
    for said in &logged {
        assert!(
            said.to_lowercase()
                .starts_with("📞 @ana is now on call until 2026-12-18 at 16:50 utc"),
            "{said}"
        );
    }
    Ok(())
}
