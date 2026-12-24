//! A project that an admin of the server blocked sends people nothing on any channel, and says so
//! where a page was due (#17186). While push is turned off for the whole server, no project pushes
//! anything (#17958).

use super::{
    local_ssrf_policy, mock_telephony_and_chat_router, seed_timeline, AllEnterpriseFeatures,
};
use crate::test_helpers::{seed_row, unreachable_pg_pool};
use crate::user_notifications::{
    ChannelDeliveryOutcome, ChannelDispatcher, NotificationAbout, NotificationChannelsScope,
    SendUserNotificationRequest, UserNotificationService,
};
use axum::extract::Request;
use axum::middleware::{from_fn, Next};
use ou_config::EnvSource;
use ou_delivery_ledger::CustomChannelIdentity;
use ou_notifications::email_templates::EmailEnvelope;
use ou_notifications::messaging_push::{
    ExpoPlatform, ExpoPushClient, ExpoPushTarget, PushDeliveryLevel,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use parking_lot::Mutex;
use serde_json::{json, Map};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every kind of message that no paid channel's gate stands before, as a refusal names it.
const KINDS: [&str; 6] = [
    "Push notification",
    "Webhook",
    "Custom Channel",
    "Slack message",
    "Microsoft Teams message",
    "Mattermost message",
];

fn blocked(kind: &str) -> String {
    format!("{kind} not sent: This project has been blocked. Please contact your administrator.")
}

const PUSH_IS_OFF: &str = "Push notification not sent: Push notifications are turned off on this server. Your administrator can turn them on in the Admin Dashboard, under Settings > Push Notifications.";

/// The event that tells the owners of an incident.
const OWNED: &str = "Send notification when an incident I own is created";

/// The push service, the chat tools and the endpoints of the people, and the requests they got.
struct Outside {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Outside {
    async fn start() -> std::io::Result<Self> {
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = Arc::clone(&requests);
        let routes =
            mock_telephony_and_chat_router().layer(from_fn(move |request: Request, next: Next| {
                seen.lock().push(request.uri().path().to_string());
                next.run(request)
            }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, routes).await;
        });
        Ok(Self { address, requests })
    }

    fn dispatcher(&self, pool: PgPool) -> ChannelDispatcher {
        let env = EnvSource::from_pairs([
            ("MICROSOFT_TEAMS_APP_CLIENT_ID", "teams-client-id"),
            ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "teams-client-secret"),
        ]);
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(self.address.clone());
        teams.retry_max_attempts = 1;
        ChannelDispatcher::new(pool, None, &env, false, "https://oneuptime.example.com")
            .with_expo_push_client(ExpoPushClient::new(
                format!("{}/push/send", self.address),
                format!("{}/push/receipts", self.address),
                None,
            ))
            .with_slack_client(SlackClient::new(self.address.clone(), false))
            .with_teams_client(teams)
            .with_ssrf_policy(local_ssrf_policy())
            .with_enterprise_features(Arc::new(AllEnterpriseFeatures))
    }

    /// Sends the message `kind` names: what became of it, and how many requests it made.
    async fn send(
        &self,
        dispatcher: &ChannelDispatcher,
        kind: &str,
        about: &NotificationAbout,
    ) -> (ChannelDeliveryOutcome, usize) {
        self.requests.lock().clear();
        let outcome = match kind {
            "Push notification" => {
                let target = ExpoPushTarget {
                    to: "ExponentPushToken[phone]".to_string(),
                    title: "Page".to_string(),
                    body: "The API is down".to_string(),
                    url: None,
                    level: PushDeliveryLevel::Standard,
                    sound_name: None,
                    volume: None,
                    platform: ExpoPlatform::Ios,
                    category_id: None,
                    data: BTreeMap::new(),
                };
                dispatcher
                    .send_push(target, Some("ios"), Some("Phone"), about)
                    .await
            }
            "Webhook" => {
                let url = format!("{}/webhook-ok", self.address);
                dispatcher
                    .send_webhook(&url, None, Some("test"), &json!({}), about)
                    .await
            }
            "Custom Channel" => {
                let url = format!("{}/custom-channel", self.address);
                dispatcher
                    .send_custom_channel_page(&url, None, Some("test"), &json!({}), about)
                    .await
            }
            chat => {
                let tool = match chat {
                    "Slack message" => "Slack",
                    "Microsoft Teams message" => "MicrosoftTeams",
                    _ => "Mattermost",
                };
                dispatcher
                    .send_workspace_dm(tool, "person-1", "Page", "The API is down", about)
                    .await
            }
        };
        (outcome, self.requests.lock().len())
    }
}

/// A project connected to every chat tool, and a person of it.
async fn project(
    pool: &PgPool,
    outside: &Outside,
    is_blocked: bool,
) -> Result<NotificationAbout, Box<dyn std::error::Error>> {
    let project = seed_row(
        pool,
        "",
        "Project",
        json!({ "name": "Acme", "isBlocked": is_blocked }),
    )
    .await?;
    let email = format!("{}@example.com", Uuid::new_v4().simple());
    let user = seed_row(pool, "", "User", json!({ "name": "Ada", "email": email })).await?;
    let mattermost = json!({ "serverUrl": outside.address, "accessToken": "token" }).to_string();
    for (tool, token, misc) in [
        ("Slack", "xoxb-token", json!({})),
        (
            "MicrosoftTeams",
            "token",
            json!({ "serviceUrl": outside.address, "tenantId": "tenant-1" }),
        ),
        ("Mattermost", mattermost.as_str(), json!({})),
    ] {
        seed_row(
            pool,
            &project,
            "WorkspaceProjectAuthToken",
            json!({
                "workspaceType": tool,
                "authToken": token,
                "workspaceProjectId": "T1",
                "miscData": misc,
            }),
        )
        .await?;
    }
    Ok(NotificationAbout {
        project_id: Some(Uuid::parse_str(&project)?),
        user_id: Some(Uuid::parse_str(&user)?),
        ..NotificationAbout::default()
    })
}

/// `about`, for a page of its person that is being sent.
async fn page(
    pool: &PgPool,
    about: &NotificationAbout,
) -> Result<NotificationAbout, Box<dyn std::error::Error>> {
    let (project, user) = (
        about.project_id.ok_or("a project")?,
        about.user_id.ok_or("a person")?,
    );
    Ok(NotificationAbout {
        user_on_call_log_timeline_id: Some(
            seed_timeline(pool, project, user, "Sending", "Sending").await?,
        ),
        ..about.clone()
    })
}

/// Turns push off or on for the whole server.
async fn turn_push_off(pool: &PgPool, is_off: bool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "disablePushNotifications")
           VALUES ($1, 1, $2)
           ON CONFLICT ("_id") DO UPDATE SET "disablePushNotifications" = $2"#,
    )
    .bind(Uuid::nil())
    .bind(is_off)
    .execute(pool)
    .await?;
    Ok(())
}

/// What the on-call log says of `page`: its status, and why.
async fn line_of(pool: &PgPool, page: &NotificationAbout) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(page.user_on_call_log_timeline_id)
    .fetch_one(pool)
    .await
}

/// Makes the person of `about` a member of the project, told of their incidents on `channel`.
async fn member(pool: &PgPool, about: &NotificationAbout, channel: &str) -> TestResult {
    let project = about.project_id.ok_or("a project")?.to_string();
    let user = about.user_id;
    let team = seed_row(pool, &project, "Team", json!({ "name": "Members" })).await?;
    seed_row(
        pool,
        &project,
        "TeamMember",
        json!({ "teamId": team, "userId": user, "hasAcceptedInvitation": true }),
    )
    .await?;
    let mut setting = json!({ "userId": user, "eventType": OWNED });
    setting[channel] = json!(true);
    seed_row(pool, &project, "UserNotificationSetting", setting).await?;
    Ok(())
}

#[tokio::test]
async fn a_blocked_project_sends_people_nothing_and_its_pages_say_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outside = Outside::start().await?;
    let dispatcher = outside.dispatcher(pool.clone());
    let open = project(&pool, &outside, false).await?;
    let closed = project(&pool, &outside, true).await?;
    for kind in KINDS {
        let (sent, requests) = outside
            .send(&dispatcher, kind, &page(&pool, &open).await?)
            .await;
        assert!(sent.sent, "{kind}: {}", sent.status_message);
        assert!(requests > 0, "{kind} left no trace");

        let page = page(&pool, &closed).await?;
        let (refused, requests) = outside.send(&dispatcher, kind, &page).await;
        assert!(!refused.sent, "{kind}");
        assert_eq!(refused.status_message, blocked(kind));
        assert_eq!(requests, 0, "{kind} left the server");
        let line = line_of(&pool, &page).await?;
        assert_eq!(line, ("Error".to_string(), blocked(kind)));
    }
    Ok(())
}

#[tokio::test]
async fn no_page_is_pushed_while_push_is_turned_off_for_the_whole_server() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outside = Outside::start().await?;
    let dispatcher = outside.dispatcher(pool.clone());
    let about = project(&pool, &outside, false).await?;

    turn_push_off(&pool, true).await?;
    let held = page(&pool, &about).await?;
    let (refused, requests) = outside.send(&dispatcher, "Push notification", &held).await;
    assert!(!refused.sent);
    assert_eq!(refused.status_message, PUSH_IS_OFF);
    assert_eq!(requests, 0);
    let line = line_of(&pool, &held).await?;
    assert_eq!(line, ("Error".to_string(), PUSH_IS_OFF.to_string()));
    // The other ways to a person stay open.
    let (sent, _) = outside.send(&dispatcher, "Webhook", &about).await;
    assert!(sent.sent, "{}", sent.status_message);

    turn_push_off(&pool, false).await?;
    let page = page(&pool, &about).await?;
    let (sent, requests) = outside.send(&dispatcher, "Push notification", &page).await;
    assert!(sent.sent, "{}", sent.status_message);
    assert_eq!(requests, 1);
    assert_eq!(line_of(&pool, &page).await?.0, "Sent");
    Ok(())
}

#[tokio::test]
async fn owners_are_not_told_by_push_while_push_is_turned_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outside = Outside::start().await?;
    let service = UserNotificationService::new(outside.dispatcher(pool.clone()));
    let about = project(&pool, &outside, false).await?;
    member(&pool, &about, "alertByPush").await?;
    let phone = json!({
        "userId": about.user_id, "deviceToken": "ExponentPushToken[phone]", "deviceType": "ios",
        "deviceName": "Phone", "isVerified": true,
    });
    let project = about.project_id.ok_or("a project")?.to_string();
    seed_row(&pool, &project, "UserPush", phone).await?;
    let mut reached = Vec::new();
    for is_off in [true, false] {
        turn_push_off(&pool, is_off).await?;
        reached.push(tell_owner(&outside, &service, &about).await?);
    }
    assert_eq!(reached, [(0, 1, 0), (1, 0, 1)]);
    Ok(())
}

/// Tells the person of `about` of an incident of theirs: how many messages went out, how many did
/// not, and how many requests that made.
async fn tell_owner(
    outside: &Outside,
    service: &UserNotificationService,
    about: &NotificationAbout,
) -> Result<(u64, u64, usize), Box<dyn std::error::Error>> {
    outside.requests.lock().clear();
    let summary = service
        .send_user_notification(&SendUserNotificationRequest {
            project_id: about.project_id.ok_or("a project")?,
            user_id: about.user_id.ok_or("a person")?,
            event_type: OWNED.to_string(),
            channels: NotificationChannelsScope::All,
            email_envelope: EmailEnvelope {
                subject: "The API is down".to_string(),
                is_subject_literal: true,
                template_type: None,
                vars: Map::new(),
                body: Some("The API is down".to_string()),
                language: None,
            },
            sms_message: "The API is down".to_string(),
            call_message: "The API is down".to_string(),
            push_title: "The API is down".to_string(),
            push_body: "The API is down".to_string(),
            push_url: None,
            whatsapp: None,
            telegram_html: None,
            workspace_markdown: None,
            about: about.clone(),
        })
        .await?;
    let requests = outside.requests.lock().len();
    Ok((summary.succeeded, summary.failed, requests))
}

#[tokio::test]
async fn a_message_to_a_person_does_not_reach_the_custom_channels_of_a_blocked_project(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outside = Outside::start().await?;
    let service = UserNotificationService::new(outside.dispatcher(pool.clone()));
    seed_row(
        &pool,
        "",
        "CustomNotificationChannel",
        json!({
            "name": "Pager bridge",
            "transport": "http",
            "secret": "channel-secret",
            "webhookUrl": format!("{}/custom-channel", outside.address),
            "isEnabled": true,
            "mqttRetain": false,
        }),
    )
    .await?;
    let mut reached = Vec::new();
    for is_blocked in [false, true] {
        let about = project(&pool, &outside, is_blocked).await?;
        member(&pool, &about, "alertByCustomChannel").await?;
        reached.push(tell_owner(&outside, &service, &about).await?);
    }
    assert_eq!(reached, [(1, 0, 1), (0, 1, 0)]);
    Ok(())
}

#[tokio::test]
async fn a_database_that_does_not_answer_holds_only_pushes_back() -> TestResult {
    let outside = Outside::start().await?;
    let dispatcher = outside.dispatcher(unreachable_pg_pool()?);
    let about = NotificationAbout {
        project_id: Some(Uuid::new_v4()),
        custom_channel: CustomChannelIdentity::of(Uuid::new_v4().to_string(), Some("Pager bridge")),
        ..NotificationAbout::default()
    };
    // A chat tool's token is read from the database, so nothing can be sent there without one.
    for kind in ["Webhook", "Custom Channel"] {
        let (sent, requests) = outside.send(&dispatcher, kind, &about).await;
        assert!(sent.sent, "{kind}: {}", sent.status_message);
        assert_eq!(requests, 1, "{kind}");
    }
    // Push may be turned off on this server, where nothing may leave through a push service.
    let (held, requests) = outside.send(&dispatcher, "Push notification", &about).await;
    assert!(!held.sent);
    assert_eq!(
        held.status_message,
        "Push notification not sent: OneUptime could not read whether push notifications are turned off on this server."
    );
    assert_eq!(requests, 0);
    Ok(())
}

#[tokio::test]
async fn messages_go_out_again_a_minute_after_a_project_is_unblocked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outside = Outside::start().await?;
    let dispatcher = outside.dispatcher(pool.clone());
    let about = project(&pool, &outside, true).await?;
    let project_id = about.project_id.ok_or("a project")?;
    let sent = |requests: usize| if requests == 0 { "held" } else { "sent" };

    let (_, requests) = outside.send(&dispatcher, "Webhook", &about).await;
    assert_eq!(sent(requests), "held");
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    // A minute later the kept answer has run out.
    let a_minute_ago = Instant::now()
        .checked_sub(Duration::from_secs(61))
        .ok_or("this machine started less than a minute ago")?;
    dispatcher
        .blocked_projects
        .set(&project_id.to_string(), true, a_minute_ago);
    let (_, requests) = outside.send(&dispatcher, "Webhook", &about).await;
    assert_eq!(sent(requests), "sent");
    Ok(())
}
