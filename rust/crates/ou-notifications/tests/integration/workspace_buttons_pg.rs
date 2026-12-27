//! The buttons a message carries under it (Node's `appendMessageBlocks` of
//! `WorkspacePayloadButtons`), as each workspace is sent them: Slack draws the ones drawn in
//! Slack, a press as an action and a page as a link, and Mattermost gets the words alone.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::{
    WorkspaceButton, WorkspaceEventType, WorkspaceMessage, WorkspaceMessageBlocks,
    WorkspaceMessaging, WorkspaceRecord, WorkspaceType,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::model_hooks::register_model_hooks;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_bot_posts::{
    verify_mattermost_action_press, BotPost, PostBlock, PostButton, WorkspaceBotPosts,
};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Every request the workspaces got, as (method, body).
type Requests = Arc<Mutex<Vec<(String, Value)>>>;

/// The Mattermost team the project is connected to, and its "on-call" channel.
const MATTERMOST_TEAM: &str = "teamteamteamteamteamteam01";
const MATTERMOST_CHANNEL: &str = "oncalloncalloncalloncall01";

/// A Slack and a Mattermost in one server, which take every message; each has a channel called
/// "on-call".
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

/// Lets the workspaces of a test be on this machine.
fn on_this_machine() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

/// A button of the row the message carries.
fn button(
    title: &str,
    url: Option<&str>,
    action_id: &str,
    is_primary: bool,
    workspaces: &[WorkspaceType],
) -> WorkspaceButton {
    WorkspaceButton {
        title: title.to_string(),
        url: url.map(str::to_string),
        action_id: action_id.to_string(),
        value: if url.is_some() {
            String::new()
        } else {
            "record-1".to_string()
        },
        is_primary,
        workspaces: workspaces.to_vec(),
    }
}

#[tokio::test]
async fn a_messages_buttons_are_sent_to_the_workspaces_that_draw_them() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (url, requests) = start_workspaces().await?;
    let mut hooks = ou_db_pg::PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "workspace-buttons-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    // A project connected to Slack (with its bot's user, which posting as the bot needs) and
    // Mattermost, with a policy whose rules post to the "on-call" channel of each, named as the
    // Dashboard saves them.
    let (project, policy) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Payments', 'payments-' || $1::text, NOW(), NOW(), 1)"#,
    )
    .bind(policy)
    .bind(project)
    .execute(&pool)
    .await?;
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
    let messaging =
        LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://oneuptime.test")
            .with_slack_client(SlackClient::new(format!("{url}/api"), false))
            .with_ssrf_policy(on_this_machine());

    // A page to open in both, a press Slack answers, and one only Teams draws.
    let both = [WorkspaceType::Slack, WorkspaceType::MicrosoftTeams];
    let mut message = WorkspaceMessage::new(
        WorkspaceRecord::new(
            project.to_string(),
            WorkspaceEventType::OnCallDutyPolicy,
            policy.to_string(),
        ),
        "Still open: post an update.",
    );
    message.blocks.push(WorkspaceMessageBlocks::Buttons(vec![
        button(
            "📞 Join call",
            Some("https://zoom.us/j/123"),
            "JoinVideoCall",
            true,
            &both,
        ),
        button(
            "📄 Add Note",
            None,
            "AddIncidentNote",
            false,
            &[WorkspaceType::Slack],
        ),
        button(
            "Teams only",
            None,
            "AnswerInTeams",
            false,
            &[WorkspaceType::MicrosoftTeams],
        ),
    ]));
    let posted = messaging.post_message(&message).await;
    assert_eq!(posted.len(), 2, "{posted:?}");

    let first_requests = requests.lock().clone();
    let slack = first_requests
        .iter()
        .find(|(method, _)| method == "chat.postMessage")
        .map(|(_, body)| body.clone())
        .ok_or("Slack was posted to")?;
    let actions: Vec<&Value> = slack["blocks"]
        .as_array()
        .ok_or("Slack's blocks")?
        .iter()
        .filter(|block| block["type"] == "actions")
        .collect();
    assert_eq!(actions.len(), 1, "{slack}");
    let drawn: Vec<Value> = actions[0]["elements"]
        .as_array()
        .ok_or("the buttons")?
        .iter()
        .map(|element| {
            json!([
                element["text"]["text"],
                element["action_id"],
                element["value"],
                element["url"],
                element["style"],
            ])
        })
        .collect();
    assert_eq!(
        drawn,
        [
            json!([
                "📞 Join call",
                "JoinVideoCall",
                null,
                "https://zoom.us/j/123",
                "primary"
            ]),
            json!(["📄 Add Note", "AddIncidentNote", "record-1", null, null]),
        ]
    );

    let mattermost = first_requests
        .iter()
        .find(|(method, _)| method == "posts")
        .map(|(_, body)| body.clone())
        .ok_or("Mattermost was posted to")?;
    assert_eq!(mattermost["message"], "Still open: post an update.");
    assert!(
        !mattermost.to_string().contains("Join call"),
        "Mattermost draws no buttons: {mattermost}"
    );

    // A kept remediation fix message (`keep_posts_as: RemediationFix:<id>`) posts Markdown,
    // Context and Buttons, saves `WorkspaceLiveMessage`, and `refresh_kept_message_blocks` edits
    // it in place via `chat.update` preserving the lead text while replacing the appended blocks
    // and stripping the action buttons (#15545).
    let fix_key = format!("RemediationFix:{}", Uuid::new_v4());
    let mut proposal = WorkspaceMessage::new(
        WorkspaceRecord::new(
            project.to_string(),
            WorkspaceEventType::OnCallDutyPolicy,
            policy.to_string(),
        ),
        "OneUptime AI proposed a fix for Checkout is down.",
    );
    proposal.keep_posts_as = Some(fix_key.clone());
    proposal.blocks.push(WorkspaceMessageBlocks::Markdown {
        text: "Command: `kubectl rollout restart deploy/api`".to_string(),
        workspaces: vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
    });
    proposal.blocks.push(WorkspaceMessageBlocks::Context {
        text: "Waiting for approval".to_string(),
        workspaces: vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
    });
    proposal.blocks.push(WorkspaceMessageBlocks::Buttons(vec![
        button(
            "Review and approve",
            None,
            "ViewApproveRemediation",
            true,
            &[WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
        ),
        button(
            "Dismiss",
            None,
            "DismissRemediation",
            false,
            &[WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
        ),
    ]));
    let proposal_posted = messaging.post_message(&proposal).await;
    assert_eq!(proposal_posted.len(), 2, "{proposal_posted:?}");

    messaging
        .refresh_kept_message_blocks(
            &project.to_string(),
            &fix_key,
            &[WorkspaceMessageBlocks::Context {
                text: "Approved by Jane Doe.".to_string(),
                workspaces: vec![WorkspaceType::Slack, WorkspaceType::MicrosoftTeams],
            }],
        )
        .await;

    let all_requests = requests.lock().clone();
    let updated = all_requests
        .iter()
        .find(|(method, _)| method == "chat.update")
        .map(|(_, body)| body.clone())
        .ok_or("Slack received chat.update for kept remediation message")?;
    let updated_text = updated.to_string();
    assert!(
        updated_text.contains("OneUptime AI proposed a fix for Checkout is down."),
        "lead markdown preserved: {updated}"
    );
    assert!(
        updated_text.contains("Approved by Jane Doe."),
        "new status block drawn: {updated}"
    );
    assert!(
        !updated_text.contains("ViewApproveRemediation")
            && !updated_text.contains("DismissRemediation"),
        "action buttons removed on settle: {updated}"
    );
    Ok(())
}

/// A press of a button in Mattermost is checked with the key the server signs with. That is its
/// `ENCRYPTION_SECRET`, also when it was given one of its own only later, or else the key that the
/// installation made, which the database keeps.
#[tokio::test]
async fn a_button_in_mattermost_is_signed_with_the_key_its_press_is_checked_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (url, requests) = start_workspaces().await?;
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let connection =
        json!({ "serverUrl": url, "accessToken": "mm-token", "teamId": MATTERMOST_TEAM });
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("version", "projectId", "workspaceType",
               "workspaceProjectId", "authToken", "miscData")
           VALUES (1, $1, 'Mattermost', 'T_ACME', $2, '{}')"#,
    )
    .bind(project)
    .bind(connection.to_string())
    .execute(&pool)
    .await?;

    let acknowledge = PostButton {
        title: "Acknowledge".to_owned(),
        action_id: "AcknowledgeIncident".to_owned(),
        value: "incident-1".to_owned(),
        url: None,
        is_primary: true,
    };
    let message = [
        PostBlock::Markdown("Checkout is down".to_owned()),
        PostBlock::Buttons(vec![acknowledge]),
    ];
    let channels = ["on-call".to_owned()];
    let post = async |secret: &str| {
        let config = PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        };
        let executor = SqlxPgExecutor::new(pool.clone(), None);
        let service = Arc::new(PgService::new(Arc::new(executor), config));
        let posts = WorkspaceBotPosts::new(pool.clone(), service);
        let post = BotPost {
            channel_names: &channels,
            ..BotPost::new(WorkspaceType::Mattermost, &message)
        };
        let posted = posts
            .with_ssrf_policy(on_this_machine())
            .post(project, &post)
            .await;
        assert!(posted.errors.is_empty(), "{:?}", posted.errors);
        requests.lock().last().map(|(_, sent)| sent.clone())
    };
    let (shipped, own) = ("please-change-this-to-random-value", "the operator's own");
    for secret in [own, shipped, own] {
        let sent = post(secret).await.ok_or("nothing was sent")?;
        let context = sent.pointer("/props/attachments/0/actions/0/integration/context");
        let made: Option<String> =
            sqlx::query_scalar(r#"SELECT "signingKey" FROM "InstanceTokenSigningKey""#)
                .fetch_optional(&pool)
                .await?;
        let key = made.filter(|_| secret == shipped);
        let key = key.unwrap_or_else(|| secret.to_owned());
        let press = verify_mattermost_action_press(&key, context, Some(MATTERMOST_TEAM), None);
        let press = press.map(|press| (press.action_id, press.value));
        let asks_for = ("AcknowledgeIncident".to_owned(), "incident-1".to_owned());
        assert_eq!(press, Some(asks_for), "{secret}: {sent}");
    }

    // While the key cannot be read, a message goes out without buttons that would do nothing.
    sqlx::query(r#"ALTER TABLE "InstanceTokenSigningKey" RENAME TO "away""#)
        .execute(&pool)
        .await?;
    let log = ou_testkit::CapturedLog::default();
    let _listening = log.listen();
    let sent = post(shipped).await.ok_or("nothing was sent")?;
    assert_eq!(sent["message"], "Checkout is down");
    assert_eq!(sent["props"], Value::Null, "{sent}");
    let mut told = log.lines();
    told.retain(|line| line.starts_with("ERROR ") && line.contains("without their buttons"));
    assert_eq!(told.len(), 1, "{told:?}");
    Ok(())
}
