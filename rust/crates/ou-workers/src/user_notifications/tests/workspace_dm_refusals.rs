//! What the on-call log says of a page to Slack, Microsoft Teams or Mattermost that was not sent
//! (#17189): where to connect the workspace, or what a post in a channel says of the same
//! refusal, and never the chat server's address or the bot's token.

use super::{local_ssrf_policy, seed_timeline, StaticHostResolver};
use crate::test_helpers::{seed_row, Endpoint};
use crate::user_notifications::workspace_dm::trusted_service_url;
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use ou_config::EnvSource;
use ou_http_kit::testing::TestError;
use ou_notifications::another_try::AnotherTry;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::fake_microsoft::{FakeMicrosoft, BOT_SIGN_IN};
use ou_notifications::teams::signed_bot::BOT_APP_ID;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), TestError>;

/// The three workspaces a person can be paged in, by their stored and their shown names.
const WORKSPACES: [(&str, &str); 3] = [
    ("Slack", "Slack"),
    ("MicrosoftTeams", "Microsoft Teams"),
    ("Mattermost", "Mattermost"),
];

/// The token of the project's bot, which some answers below say back.
pub(super) const BOT_TOKEN: &str = "made-up-bot-token";

/// The account of the person paged.
pub(super) const ACCOUNT: &str = "person-1";

/// An address no server answers at.
const NOBODY: &str = "http://127.0.0.1:1";

/// Before what is said of a page that is sent again.
const AGAIN: &str = "Again: ";

/// Somebody on call in a project, and the chat server their pages go to.
pub(super) struct OnCall {
    pool: PgPool,
    pub(super) project: Uuid,
    pub(super) person: Uuid,
    pub(super) chat: Endpoint,
    /// What the chat server answers at a path; at any other, that it took the message.
    refusals: Arc<Mutex<HashMap<&'static str, (u16, Value)>>>,
}

impl OnCall {
    pub(super) async fn new(pool: &PgPool) -> Result<Self, TestError> {
        let refusals: Arc<Mutex<HashMap<&'static str, (u16, Value)>>> = Arc::default();
        let said = Arc::clone(&refusals);
        let chat = Endpoint::answering(move |path, _| {
            let taken = json!({
                "ok": true, "id": "dm-1", "channel": "D1", "ts": "1700.42",
                "access_token": BOT_TOKEN, "expires_in": 3600,
            });
            let refusal = said.lock().get(path).cloned();
            let (status, answer) = refusal.unwrap_or((200, taken));
            let status = StatusCode::from_u16(status).unwrap_or_default();
            (status, Json(answer)).into_response()
        })
        .await?;
        let person = json!({ "email": "ada@example.com", "name": "Ada" });
        let project = json!({ "name": "Checkout" });
        Ok(Self {
            person: seed_row(pool, "", "User", person).await?.parse()?,
            project: seed_row(pool, "", "Project", project).await?.parse()?,
            pool: pool.clone(),
            chat,
            refusals,
        })
    }

    /// Connects the project to `workspace`, in place of its connection before.
    pub(super) async fn connects(
        &self,
        workspace: &str,
        token: &str,
        misc_data: Value,
    ) -> TestResult {
        sqlx::query(r#"DELETE FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1"#)
            .bind(self.project)
            .execute(&self.pool)
            .await?;
        let connection = json!({
            "workspaceType": workspace,
            "authToken": token,
            "workspaceProjectId": "W1",
            "miscData": misc_data,
        });
        let project = self.project.to_string();
        seed_row(
            &self.pool,
            &project,
            "WorkspaceProjectAuthToken",
            connection,
        )
        .await?;
        Ok(())
    }

    /// Sends as the server does, with Slack and Microsoft's sign-in at `chat`.
    pub(super) fn dispatcher(&self, chat: &str) -> ChannelDispatcher {
        let mut env = EnvSource::new();
        env.set("MICROSOFT_TEAMS_APP_CLIENT_ID", "made-up-app");
        env.set("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "made-up-secret");
        env.set("MICROSOFT_TEAMS_APP_TENANT_ID", "tenant-of-the-app");
        let mut slack = SlackClient::new(chat, false);
        slack.retry_max_attempts = 0;
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(chat.to_owned());
        teams.retry_max_attempts = 0;
        ChannelDispatcher::new(self.pool.clone(), None, &env, false, "https://ou.test")
            .with_slack_client(slack)
            .with_teams_client(teams)
            .with_ssrf_policy(local_ssrf_policy())
    }

    /// Pages the person at `account`: what their on-call log says then, which is what the
    /// project's log of chat messages and the sender are told too. After [`AGAIN`] when another
    /// try may bring the page out: then their on-call log does not end with it.
    async fn told_by(
        &self,
        dispatcher: &ChannelDispatcher,
        workspace: &str,
        account: &str,
    ) -> Result<String, TestError> {
        let timeline = seed_timeline(&self.pool, self.project, self.person, "Sending", "")
            .await
            .map_err(|error| error.to_string())?;
        let about = NotificationAbout {
            project_id: Some(self.project),
            user_id: Some(self.person),
            user_on_call_log_timeline_id: Some(timeline),
            ..NotificationAbout::default()
        };
        let page = "Checkout is down";
        let outcome = dispatcher
            .send_workspace_dm(workspace, account, "Page", page, &about)
            .await;
        assert!(!outcome.sent, "{}", outcome.status_message);

        let on_call_log: (String, String) = sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
        )
        .bind(timeline)
        .fetch_one(&self.pool)
        .await?;
        let chat_log: (String, String) = sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM "WorkspaceNotificationLog"
               WHERE "projectId" = $1 AND "workspaceType" = $2 ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(self.project)
        .bind(workspace)
        .fetch_one(&self.pool)
        .await?;
        let error = ("Error".to_owned(), outcome.status_message);
        assert_eq!(chat_log, error);
        let is_final = outcome.another_try == AnotherTry::Never;
        if is_final {
            assert_eq!(on_call_log, error);
        } else {
            assert_eq!(on_call_log, ("Sending".to_owned(), String::new()));
        }

        let (_, line) = error;
        for kept_back in ["127.0.0.1", "http://", BOT_TOKEN] {
            assert!(!line.contains(kept_back), "{line}");
        }
        Ok(if is_final {
            line
        } else {
            format!("{AGAIN}{line}")
        })
    }

    /// What the on-call log says when the chat server answers `path` with `refusal`.
    async fn told_when(
        &self,
        workspace: &str,
        path: &'static str,
        refusal: (u16, Value),
    ) -> Result<String, TestError> {
        self.refusals.lock().insert(path, refusal);
        let dispatcher = self.dispatcher(&self.chat.url);
        let told = self.told_by(&dispatcher, workspace, ACCOUNT).await;
        self.refusals.lock().clear();
        told
    }

    /// How often the chat server was asked for `path`.
    fn asked_for(&self, path: &str) -> usize {
        let asked = self.chat.asked().into_iter();
        asked.filter(|request| request.path == path).count()
    }
}

#[tokio::test]
async fn a_page_with_no_connection_says_where_to_connect() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    let dispatcher = on_call.dispatcher(&on_call.chat.url);

    for (workspace, name) in WORKSPACES {
        let not_connected = format!("This project is not connected to {name}. Please go to Project Settings and connect the account.");
        let told = on_call.told_by(&dispatcher, workspace, ACCOUNT).await?;
        assert_eq!(told, not_connected);
        // A connection that lost its token is none.
        on_call.connects(workspace, " ", json!({})).await?;
        let told = on_call.told_by(&dispatcher, workspace, ACCOUNT).await?;
        assert_eq!(told, not_connected);
        let told = on_call.told_by(&dispatcher, workspace, " ").await?;
        assert_eq!(told, format!("This account is not connected to {name}. Please go to User Settings and connect the account."));
    }

    // A connection that cannot be read is not one that is missing: nobody is sent to connect it.
    sqlx::query(r#"ALTER TABLE "WorkspaceProjectAuthToken" RENAME TO "NotReadable""#)
        .execute(&pool)
        .await?;
    for (workspace, name) in WORKSPACES {
        let told = on_call.told_by(&dispatcher, workspace, ACCOUNT).await?;
        assert_eq!(
            told,
            format!("{AGAIN}OneUptime could not read this project's connection to {name}.")
        );
    }
    assert!(on_call.chat.asked().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_page_slack_refuses_says_why_and_who_can_fix_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    on_call.connects("Slack", BOT_TOKEN, json!({})).await?;

    let refused = |code: &str| (200, json!({ "ok": false, "error": code }));
    let cases = [
        (refused("token_revoked"), "OneUptime's connection to Slack no longer works. Please ask a Project Admin to reconnect Slack in Project Settings > Workspace > Slack. Slack said: token_revoked."),
        (refused("user_not_found"), "Slack could not find this person's account, or it is deactivated. Ask them to connect their Slack account in OneUptime's User Settings. Slack said: user_not_found."),
        // Slack's word for a person of another workspace; no channel is involved.
        (refused("channel_not_found"), "Slack could not find this person's account, or it is deactivated. Ask them to connect their Slack account in OneUptime's User Settings. Slack said: channel_not_found."),
        ((503, json!({ "seen": BOT_TOKEN })), "Again: Slack could not answer just now. Try again in a few minutes. Slack said: http_503."),
    ];
    for (refusal, line) in cases {
        let told = on_call.told_when("Slack", "/chat.postMessage", refusal);
        assert_eq!(told.await?, line);
    }
    let away = on_call.dispatcher(NOBODY);
    assert_eq!(
        on_call.told_by(&away, "Slack", ACCOUNT).await?,
        "Again: Slack could not be reached: the connection was refused."
    );
    Ok(())
}

#[tokio::test]
async fn a_page_microsoft_teams_refuses_says_why_and_who_can_fix_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    let connection = json!({ "serviceUrl": on_call.chat.url, "tenantId": "tenant-1" });
    on_call
        .connects("MicrosoftTeams", BOT_TOKEN, connection)
        .await?;

    let sign_in = "/tenant-of-the-app/oauth2/v2.0/token";
    let chat = "/v3/conversations";
    let post = "/v3/conversations/dm-1/activities";
    let refused = |status: u16, code: &str, message: &str| {
        (
            status,
            json!({ "error": { "code": code, "message": message } }),
        )
    };
    let entra = json!({
        "error": "invalid_client",
        "error_description": "AADSTS7000222: The client secret keys of app 'made-up-app' are expired. Trace ID: 0000",
    });
    let cases = [
        (sign_in, (401, entra), "Microsoft Teams refused the request. If it keeps happening, report it to support with Microsoft Teams' answer. Microsoft Teams said: AADSTS7000222."),
        (chat, refused(401, "Unauthorized", "The token made-up-bot-token was revoked."), "OneUptime's connection to Microsoft Teams no longer works. Please ask a Project Admin to reconnect Microsoft Teams in Project Settings > Workspace > Microsoft Teams. Microsoft Teams said: 401 Unauthorized: The token [REDACTED] was revoked."),
        (post, refused(403, "Forbidden", "The bot is not part of the conversation roster."), "The OneUptime app is not installed for this Microsoft Teams user. Ask them to add the OneUptime app in Microsoft Teams (personal scope) so the bot can message them directly."),
        (post, refused(403, "ConversationBlockedByUser", "User blocked the conversation with the bot."), "This person blocked OneUptime's bot in Microsoft Teams. They can unblock it in their chat with OneUptime. Microsoft Teams said: 403 ConversationBlockedByUser: User blocked the conversation with the bot."),
    ];
    for (path, refusal, line) in cases {
        let told = on_call.told_when("MicrosoftTeams", path, refusal);
        assert_eq!(told.await?, line);
    }

    // Neither Microsoft's sign-in answers, nor the address of its service.
    let away = on_call.dispatcher(NOBODY);
    let told = on_call.told_by(&away, "MicrosoftTeams", ACCOUNT).await?;
    assert_eq!(
        told,
        "Again: Microsoft Entra ID could not be reached: the connection was refused."
    );
    let elsewhere = json!({ "serviceUrl": NOBODY, "tenantId": "tenant-1" });
    on_call
        .connects("MicrosoftTeams", BOT_TOKEN, elsewhere)
        .await?;
    let there = on_call.dispatcher(&on_call.chat.url);
    let told = on_call.told_by(&there, "MicrosoftTeams", ACCOUNT).await?;
    assert_eq!(
        told,
        "Again: Microsoft Teams could not be reached: the connection was refused."
    );
    Ok(())
}

/// The bot signs in where the server's app is registered, whichever organization the project is
/// connected to, and writes to the person in theirs (#20817).
#[tokio::test]
async fn the_bot_of_the_servers_app_writes_to_people_of_another_organization() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    let microsoft = FakeMicrosoft::start().await?;
    let connection = json!({ "serviceUrl": microsoft.address(), "tenantId": "W1" });
    on_call
        .connects("MicrosoftTeams", "graph-token", connection)
        .await?;
    let on_a_server_set_to = |settings: &EnvSource| {
        ChannelDispatcher::new(pool.clone(), None, settings, false, "https://ou.test")
            .with_teams_client(microsoft.client())
    };

    let server = on_a_server_set_to(&EnvSource::from_pairs(FakeMicrosoft::settings()));
    let about = NotificationAbout {
        project_id: Some(on_call.project),
        user_id: Some(on_call.person),
        ..NotificationAbout::default()
    };
    // A link that names a creator must not supply a personalConversationId; the DM opens a fresh
    // conversation instead of posting into the ignored chat.
    let typed_account = json!({
        "userId": on_call.person,
        "workspaceType": "MicrosoftTeams",
        "workspaceUserId": ACCOUNT,
        "authToken": "graph-token",
        "createdByUserId": on_call.person,
        "miscData": { "personalConversationId": "a:ignored-by-creator" },
    });
    let project = on_call.project.to_string();
    seed_row(&pool, &project, "WorkspaceUserAuthToken", typed_account).await?;
    let sent = server
        .send_workspace_dm(
            "MicrosoftTeams",
            ACCOUNT,
            "Page",
            "Checkout is down",
            &about,
        )
        .await;
    assert!(sent.sent, "{}", sent.status_message);
    assert!(microsoft.posted_in("a:ignored-by-creator").is_empty());
    let opened = microsoft.chats_opened();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0]["bot"]["id"], json!(format!("28:{BOT_APP_ID}")));
    assert_eq!(opened[0]["members"], json!([{ "id": ACCOUNT }]));
    assert_eq!(opened[0]["channelData"]["tenant"]["id"], json!("W1"));
    assert_eq!(microsoft.posted_in("a:chat-with-person-1").len(), 1);

    // To somebody who wrote to the bot before, in the chat they wrote in (sign-in link).
    let account = json!({
        "userId": on_call.person, "workspaceType": "MicrosoftTeams", "workspaceUserId": ACCOUNT,
        "authToken": "graph-token", "miscData": { "personalConversationId": "a:kept" },
    });
    seed_row(&pool, &project, "WorkspaceUserAuthToken", account).await?;
    let sent = server
        .send_workspace_dm(
            "MicrosoftTeams",
            ACCOUNT,
            "Page",
            "Checkout is down",
            &about,
        )
        .await;
    assert!(sent.sent, "{}", sent.status_message);
    assert_eq!(microsoft.posted_in("a:kept").len(), 1);
    assert_eq!(microsoft.chats_opened().len(), 1);
    assert_eq!(microsoft.sign_ins(), [BOT_SIGN_IN]);

    let without_an_app = on_a_server_set_to(&EnvSource::new());
    let told = on_call
        .told_by(&without_an_app, "MicrosoftTeams", ACCOUNT)
        .await?;
    assert_eq!(told, "This server's Microsoft Teams app is not set up. Set MICROSOFT_TEAMS_APP_CLIENT_ID and MICROSOFT_TEAMS_APP_CLIENT_SECRET.");
    assert_eq!(microsoft.posted_in("a:kept").len(), 1);
    Ok(())
}

#[test]
fn a_stored_address_that_is_not_microsofts_gives_way_to_the_clouds_own() -> TestResult {
    let teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true);
    let of_the_cloud = teams.service_url_of(None)?;
    let stored = Some("https://chat.example.com/teams");
    assert_eq!(trusted_service_url(&teams, stored)?, of_the_cloud);
    let microsofts = Some("https://smba.trafficmanager.net/emea");
    let trusted = trusted_service_url(&teams, microsofts)?;
    assert!(trusted.contains("/emea"), "{trusted}");
    Ok(())
}

#[tokio::test]
async fn a_page_mattermost_refuses_says_why_and_who_can_fix_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    let connection =
        |server: &str| json!({ "serverUrl": server, "accessToken": BOT_TOKEN }).to_string();
    let here = connection(&on_call.chat.url);
    let bot = json!({ "botUserId": "bot-1" });
    on_call.connects("Mattermost", &here, bot.clone()).await?;

    let direct = "/api/v4/channels/direct";
    let post = "/api/v4/posts";
    let refused =
        |status: u16, id: &str, said: &str| (status, json!({ "id": id, "message": said }));
    let cases = [
        (direct, refused(401, "api.context.session_expired.app_error", "Session made-up-bot-token has expired."), "OneUptime's Mattermost bot token no longer works: it was revoked, or the bot was deactivated. Please ask a Project Admin to reconnect Mattermost in Project Settings > Workspace > Mattermost. Mattermost said: Session [REDACTED] has expired."),
        (direct, refused(404, "app.user.missing_account.const", "Unable to find the user."), "Mattermost could not find this person's account, or it is deactivated. Ask them to connect their Mattermost account in OneUptime's User Settings. Mattermost said: Unable to find the user."),
        (direct, (201, json!({})), "Again: Mattermost answered with a direct message channel OneUptime could not read."),
        (post, refused(500, "", ""), "Again: The Mattermost server could not answer just now. Check that it is running, then try again in a few minutes. Mattermost said: HTTP 500."),
    ];
    for (path, refusal, line) in cases {
        let told = on_call.told_when("Mattermost", path, refusal);
        assert_eq!(told.await?, line);
    }
    let dispatcher = on_call.dispatcher(&on_call.chat.url);
    on_call
        .connects("Mattermost", &connection(NOBODY), bot)
        .await?;
    let told = on_call.told_by(&dispatcher, "Mattermost", ACCOUNT).await?;
    assert_eq!(
        told,
        "Again: The Mattermost server could not be reached: the connection was refused."
    );

    // Whose chat it is, is asked when the connection does not say; the message goes nowhere else
    // when that fails.
    on_call.connects("Mattermost", &here, json!({})).await?;
    let posts = on_call.asked_for(post);
    let revoked = refused(
        401,
        "api.context.session_expired.app_error",
        "Sign in again.",
    );
    let told = on_call.told_when("Mattermost", "/api/v4/users/me", revoked);
    assert_eq!(told.await?, "OneUptime's Mattermost bot token no longer works: it was revoked, or the bot was deactivated. Please ask a Project Admin to reconnect Mattermost in Project Settings > Workspace > Mattermost. Mattermost said: Sign in again.");
    assert_eq!(on_call.asked_for(post), posts);

    // A connection that does not say where the server is.
    on_call.connects("Mattermost", BOT_TOKEN, json!({})).await?;
    assert_eq!(on_call.told_by(&dispatcher, "Mattermost", ACCOUNT).await?, "OneUptime cannot post in Mattermost with this project's connection. Please ask a Project Admin to reconnect Mattermost in Project Settings > Workspace > Mattermost.");
    Ok(())
}

/// Why the address of the project's server is refused is told where the network is the reader's own.
#[tokio::test]
async fn a_page_to_a_mattermost_server_that_may_not_be_called_says_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let on_call = OnCall::new(&pool).await?;
    let connection = json!({
        "serverUrl": "http://chat.internal.example.com",
        "accessToken": BOT_TOKEN,
    });
    on_call
        .connects("Mattermost", &connection.to_string(), json!({}))
        .await?;
    let nowhere = Err("no such host".to_owned());
    let private = Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 7))]);
    // Which of the two it is does not show in what follows either.
    let hidden = "Again: Mattermost server address could not be reached.";
    for (is_for_many_customers, found, line) in [
        ("true", nowhere.clone(), hidden),
        ("true", private.clone(), hidden),
        ("false", nowhere, "Again: Mattermost server address hostname could not be resolved via DNS."),
        ("false", private, "Mattermost server address resolves to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST."),
    ] {
        let settings = EnvSource::from_pairs([("BILLING_ENABLED", is_for_many_customers)]);
        let dispatcher = on_call
            .dispatcher(&on_call.chat.url)
            .with_ssrf_policy(webhook_ssrf_policy(&settings))
            .with_host_resolver(Arc::new(StaticHostResolver { result: found }));
        let told = on_call.told_by(&dispatcher, "Mattermost", ACCOUNT).await?;
        assert_eq!(told, line);
    }
    Ok(())
}
