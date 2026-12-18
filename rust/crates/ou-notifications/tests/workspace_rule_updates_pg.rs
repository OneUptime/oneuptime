//! Which channels a message reaches, as each channel's rule chose on its Updates step (Node's
//! `NotificationRuleUpdates.wantsUpdate` and `WorkspaceNotificationRuleService
//! .getMessageDestinationsWanting`): a rule that chose updates (`updatesToPost`) posts only
//! those, one that chose none posts every update, and a message said one way for some
//! channels and another way for the rest reaches each channel once.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessaging, WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::model_hooks::register_model_hooks;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type SlackPosts = Arc<Mutex<Vec<String>>>;

/// The channels of the Slack workspace, by the names the rules post to.
const CHANNELS: [(&str, &str); 4] = [
    ("now", "C_NOW"),
    ("next", "C_NEXT"),
    ("both", "C_BOTH"),
    ("every", "C_EVERY"),
];

/// A Slack that takes every message: the channels posted in, in order.
async fn start_slack() -> Result<(String, SlackPosts), std::io::Error> {
    let posts: SlackPosts = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/api/{method}",
            post(
                |axum::extract::Path(method): axum::extract::Path<String>,
                 State(posts): State<SlackPosts>,
                 body: Bytes| async move {
                    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    if method == "chat.postMessage" {
                        posts
                            .lock()
                            .push(parsed["channel"].as_str().unwrap_or_default().to_string());
                    }
                    Json(json!({
                        "ok": true,
                        "ts": "1700000000.000100",
                        "channel": parsed["channel"],
                        "channels": CHANNELS
                            .map(|(name, id)| json!({ "id": id, "name": name })),
                        "members": ["U_BOT"],
                    }))
                },
            ),
        )
        .with_state(Arc::clone(&posts));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}/api"), posts))
}

/// A rule of `event_type` posting to the channel named, with the updates it chose (`None`: a rule
/// saved before rules chose, which posts every update) and what else its JSON says. Returns
/// its id.
async fn rule(
    pool: &PgPool,
    project: Uuid,
    event_type: &str,
    channel: &str,
    updates_to_post: Option<&[&str]>,
    extra: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let mut notification_rule = json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": channel,
    });
    if let Some(rule) = notification_rule.as_object_mut() {
        if let Some(updates) = updates_to_post {
            rule.insert("updatesToPost".to_string(), json!(updates));
        }
        if let Some(extra) = extra.as_object() {
            rule.extend(extra.clone());
        }
    }
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "projectId", "name", "eventType",
               "workspaceType", "notificationRule", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Slack', $5, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("Rule for {channel}"))
    .bind(event_type)
    .bind(notification_rule)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The channels `message` reached, sorted.
async fn reached(
    messaging: &LiveWorkspaceMessaging,
    posts: &SlackPosts,
    message: &WorkspaceMessage,
) -> Vec<String> {
    messaging.post_message(message).await;
    let mut channels = std::mem::take(&mut *posts.lock());
    channels.sort();
    channels
}

#[tokio::test]
async fn each_channel_gets_the_updates_its_rule_chose_and_one_message_of_a_change() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (slack_url, posts) = start_slack().await?;
    let mut hooks = ou_db_pg::PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "rule-updates-secret".to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(&pool)
    .await?;
    let mut token = serde_json::Map::new();
    token.insert("projectId".to_owned(), json!(project.to_string()));
    token.insert("workspaceType".to_owned(), json!("Slack"));
    token.insert("workspaceProjectId".to_owned(), json!("T_ACME"));
    token.insert("authToken".to_owned(), json!("xoxb-acme"));
    token.insert("miscData".to_owned(), json!({ "botUserId": "U_BOT" }));
    service
        .create(
            find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?,
            token,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let policy = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Payments', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy)
    .bind(project)
    .bind(format!("payments-{}", policy.simple()))
    .execute(&pool)
    .await?;

    // Four channels of the policy: one wants who is on call now, one who is next, one both
    // (and mentions who comes on call), and one has a rule saved before rules chose.
    let on_call_policy = "On-Call Duty Policy";
    let wants_now = rule(
        &pool,
        project,
        on_call_policy,
        "now",
        Some(&["OnCallNow"]),
        json!({}),
    )
    .await?;
    rule(
        &pool,
        project,
        on_call_policy,
        "next",
        Some(&["OnCallNext"]),
        json!({}),
    )
    .await?;
    rule(
        &pool,
        project,
        on_call_policy,
        "both",
        Some(&["OnCallNow", "OnCallNext"]),
        json!({ "shouldMentionWhoIsOnCall": true }),
    )
    .await?;
    rule(&pool, project, on_call_policy, "every", None, json!({})).await?;
    // And the channel OneUptime opened for the policy for the first rule: it hears what that
    // rule wants (`isWantedInChannel`), as the channels the rules name do.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicy" SET "postUpdatesToWorkspaceChannels" = $2 WHERE "_id" = $1"#,
    )
    .bind(policy)
    .bind(json!([{
        "workspaceType": "Slack",
        "id": "C_OWN",
        "name": "payments-on-call",
        "notificationRuleId": wants_now.to_string(),
    }]))
    .execute(&pool)
    .await?;

    let messaging =
        LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://oneuptime.test")
            .with_slack_client(SlackClient::new(slack_url, false));
    let record = WorkspaceRecord::new(
        project.to_string(),
        WorkspaceEventType::OnCallDutyPolicy,
        policy.to_string(),
    );
    let said = |kinds: &[WorkspaceUpdateKind],
                also: Option<&[WorkspaceUpdateKind]>,
                not: Option<&[WorkspaceUpdateKind]>| {
        let mut message =
            WorkspaceMessage::new(record.clone(), "📞 Ana is now on call for Payments.");
        message.update_kinds = Some(kinds.to_vec());
        message.also_wanted_update_kinds = also.map(<[_]>::to_vec);
        message.not_wanted_update_kinds = not.map(<[_]>::to_vec);
        message
    };
    let (now, next) = (
        WorkspaceUpdateKind::OnCallNow,
        WorkspaceUpdateKind::OnCallNext,
    );

    // A hand-off with somebody next is said three ways, each to the channels that want it
    // said that way - no channel gets two.
    assert_eq!(
        reached(&messaging, &posts, &said(&[now], Some(&[next]), None)).await,
        vec!["C_BOTH", "C_EVERY"],
        "who is on call now, then who is next"
    );
    assert_eq!(
        reached(&messaging, &posts, &said(&[now], None, Some(&[next]))).await,
        vec!["C_NOW", "C_OWN"],
        "who is on call now only"
    );
    assert_eq!(
        reached(&messaging, &posts, &said(&[next], None, Some(&[now]))).await,
        vec!["C_NEXT"],
        "who is next only"
    );
    // An update a rule did not choose reaches only the rule that chose none.
    assert_eq!(
        reached(
            &messaging,
            &posts,
            &said(&[WorkspaceUpdateKind::Overrides], None, None)
        )
        .await,
        vec!["C_EVERY"]
    );
    // What a rule always posts reaches every channel.
    assert_eq!(
        reached(
            &messaging,
            &posts,
            &said(&[WorkspaceUpdateKind::Created], None, None)
        )
        .await,
        vec!["C_BOTH", "C_EVERY", "C_NEXT", "C_NOW", "C_OWN"]
    );
    // A hand-off line said with the person on call mentioned goes where a rule that wants it
    // mentions them; said without, everywhere else that wants it.
    let mentioning = |mention: bool| {
        let mut message = said(&[now], None, None);
        message.mentioning = Some(mention);
        message
    };
    assert_eq!(
        reached(&messaging, &posts, &mentioning(true)).await,
        vec!["C_BOTH"]
    );
    assert_eq!(
        reached(&messaging, &posts, &mentioning(false)).await,
        vec!["C_EVERY", "C_NOW", "C_OWN"]
    );
    Ok(())
}
