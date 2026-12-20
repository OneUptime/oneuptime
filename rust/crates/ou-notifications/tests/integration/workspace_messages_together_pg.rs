//! What one change made to many records is said as, in Slack, Microsoft Teams and Mattermost:
//! one message in each channel about the records it would have heard of, rather than one each
//! (Node's `sendWorkspaceMarkdownNotificationsTogether`, #12330).

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessageOfMany, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspaceRecord, WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// What was posted: the channel, and everything the message says.
type Posts = Arc<Mutex<Vec<(String, String)>>>;

async fn start_slack() -> Result<(String, Posts), std::io::Error> {
    let posts: Posts = Arc::default();
    let app = Router::new()
        .route(
            "/api/{method}",
            post(
                |axum::extract::Path(method): axum::extract::Path<String>,
                 State(posts): State<Posts>,
                 body: Bytes| async move {
                    let sent: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    match method.as_str() {
                        "chat.postMessage" => {
                            let channel = sent["channel"].as_str().unwrap_or_default();
                            posts.lock().push((channel.to_string(), sent.to_string()));
                            Json(json!({
                                "ok": true, "channel": sent["channel"], "ts": "1700000000.000100",
                            }))
                        }
                        // The bot is in every channel.
                        "conversations.members" => {
                            Json(json!({ "ok": true, "members": ["U_BOT"] }))
                        }
                        // The channels a rule names, found by their names.
                        "conversations.list" => Json(json!({ "ok": true, "channels": [
                            { "id": "C_ALL", "name": "c_all" },
                            { "id": "C_API", "name": "c_api" },
                        ] })),
                        _ => Json(json!({ "ok": true })),
                    }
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

/// A rule of monitors posting to `channel`, only of those whose name holds `name`, when given.
async fn rule(pool: &PgPool, project: Uuid, channel: &str, name: Option<&str>) -> TestResult {
    // By its name, as the Dashboard saves a rule's existing channels.
    let mut rule = json!({
        "shouldPostToExistingChannel": true,
        "existingChannelNames": channel.to_lowercase(),
    });
    if let Some(name) = name {
        rule["filterCondition"] = json!("All");
        rule["filters"] = json!([
            { "checkOn": "Monitor Name", "conditionType": "Contains", "value": name }
        ]);
    }
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule"
             ("_id", "projectId", "name", "eventType", "workspaceType", "notificationRule", "version")
           VALUES ($1, $2, $3, 'Monitor', 'Slack', $4, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(format!("Rule for {channel}"))
    .bind(rule)
    .execute(pool)
    .await?;
    Ok(())
}

/// A project connected to a fake Slack, with a rule of every monitor posting to `C_ALL` and one
/// of the monitors named like "API" posting to `C_API`.
struct Project {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    id: Uuid,
    operational: Uuid,
    posts: Posts,
    messaging: LiveWorkspaceMessaging,
}

impl Project {
    async fn start() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let (slack_url, posts) = start_slack().await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "together-secret".to_owned(),
                ..PgServiceConfig::default()
            },
        ));
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#,
        )
        .bind(id)
        .bind(format!("acme-{}", id.simple()))
        .execute(&pool)
        .await?;
        let token = json!({
            "projectId": id.to_string(),
            "workspaceType": "Slack",
            "workspaceProjectId": "T_ACME",
            "authToken": "xoxb-acme",
            // The bot's user, which posting as the bot needs.
            "miscData": { "botUserId": "U_BOT" },
        });
        service
            .create(
                find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?,
                token.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        rule(&pool, id, "C_ALL", None).await?;
        rule(&pool, id, "C_API", Some("API")).await?;
        // Every monitor has a status.
        let operational: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus"
                 ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES (1, $1, 'Operational', $2, '#2ab57d', 1, TRUE) RETURNING "_id""#,
        )
        .bind(id)
        .bind(format!("operational-{}", Uuid::new_v4().simple()))
        .fetch_one(&pool)
        .await?;
        let messaging = LiveWorkspaceMessaging::new(
            pool.clone(),
            Arc::clone(&service),
            "https://oneuptime.test",
        )
        .with_slack_client(SlackClient::new(slack_url, false));
        Ok(Some(Self {
            _db: db,
            pool,
            id,
            operational,
            posts,
            messaging,
        }))
    }

    /// A monitor named `name`, with the Slack channel OneUptime opened for it, when given.
    async fn monitor(&self, name: &str, own_channel: Option<&str>) -> TestResult<WorkspaceRecord> {
        let channels = own_channel.map(|channel| {
            json!([{ "workspaceType": "Slack", "id": channel, "name": channel.to_lowercase() }])
        });
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor"
                 ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
                  "postUpdatesToWorkspaceChannels")
               VALUES (1, $1, $2, $3, 'Manual', $4, $5) RETURNING "_id""#,
        )
        .bind(self.id)
        .bind(name)
        .bind(format!("m-{}", Uuid::new_v4().simple()))
        .bind(self.operational)
        .bind(channels)
        .fetch_one(&self.pool)
        .await?;
        Ok(WorkspaceRecord::new(
            self.id.to_string(),
            WorkspaceEventType::Monitor,
            monitor.to_string(),
        ))
    }

    /// What was posted since last asked, by channel.
    fn posted(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.posts.lock())
    }
}

/// `record`'s message about being put in `state`, as one of many.
fn moved(record: &WorkspaceRecord, name: &str, state: &str) -> WorkspaceMessageOfMany {
    WorkspaceMessageOfMany {
        message: WorkspaceMessage::new(record.clone(), format!("{name} alone changed to {state}")),
        say_together_as: state.to_string(),
        heading: format!("Changed the State of **{{count}} Monitors** to **{state}**:"),
        line: format!("monitor {name}"),
    }
}

/// What `channel` was told.
fn of<'a>(posted: &'a [(String, String)], channel: &str) -> Vec<&'a str> {
    posted
        .iter()
        .filter(|(posted_in, _)| posted_in == channel)
        .map(|(_, text)| text.as_str())
        .collect()
}

/// A channel whose rule matches several of the monitors hears of them in one message, a channel
/// that hears of one alone reads that monitor's own, and a change to another status is another
/// message. Nobody hears of a monitor twice.
#[tokio::test]
async fn a_channel_hears_once_of_every_record_it_would_have_heard_of() -> TestResult {
    let Some(project) = Project::start().await? else {
        return Ok(());
    };
    let mut said = Vec::new();
    for (name, state) in [
        ("API", "Offline"),
        ("Web", "Offline"),
        ("Search", "Degraded"),
    ] {
        said.push(moved(&project.monitor(name, None).await?, name, state));
    }
    project
        .messaging
        .post_messages_together(&WorkspaceMessagesOfMany {
            messages: said,
            ..WorkspaceMessagesOfMany::default()
        })
        .await;

    let posted = project.posted();
    let everything = of(&posted, "C_ALL");
    assert_eq!(everything.len(), 2, "{everything:#?}");
    let together = everything
        .iter()
        .find(|text| text.contains("monitor API"))
        .ok_or("no message names the API")?;
    assert!(together.contains("2 Monitors"), "{together}");
    assert!(together.contains("monitor Web"), "{together}");
    assert!(!together.contains("Search"), "{together}");
    assert!(!together.contains("alone"), "{together}");
    let other = everything
        .iter()
        .find(|text| text.contains("Search"))
        .ok_or("no message names Search")?;
    assert!(
        other.contains("Search alone changed to Degraded"),
        "{other}"
    );

    let api_only = of(&posted, "C_API");
    assert_eq!(api_only.len(), 1, "{api_only:#?}");
    assert!(
        api_only[0].contains("API alone changed to Offline"),
        "{api_only:#?}"
    );
    Ok(())
}

/// Records another one moved are told only in the channels their rules name, when asked: not in
/// the channels OneUptime opened for each of them, which are told apart.
#[tokio::test]
async fn shared_channels_only_leaves_out_the_records_own_channels() -> TestResult {
    let Some(project) = Project::start().await? else {
        return Ok(());
    };
    let api = project.monitor("API", Some("C_OWN_API")).await?;
    let web = project.monitor("Web", None).await?;
    let told = |shared_channels_only| WorkspaceMessagesOfMany {
        messages: vec![moved(&api, "API", "Offline"), moved(&web, "Web", "Offline")],
        shared_channels_only,
        ..WorkspaceMessagesOfMany::default()
    };

    project.messaging.post_messages_together(&told(false)).await;
    let posted = project.posted();
    let own = of(&posted, "C_OWN_API");
    assert_eq!(own.len(), 1, "{posted:#?}");
    assert!(own[0].contains("API alone changed to Offline"), "{own:#?}");
    assert_eq!(of(&posted, "C_ALL").len(), 1, "{posted:#?}");

    project.messaging.post_messages_together(&told(true)).await;
    let posted = project.posted();
    assert!(of(&posted, "C_OWN_API").is_empty(), "{posted:#?}");
    let everything = of(&posted, "C_ALL");
    assert_eq!(everything.len(), 1, "{posted:#?}");
    assert!(everything[0].contains("2 Monitors"), "{everything:#?}");
    assert_eq!(of(&posted, "C_API").len(), 1, "{posted:#?}");
    Ok(())
}

/// A channel the post that made the change went to says it already: it is not told of the
/// records again, and the others are.
#[tokio::test]
async fn a_channel_that_heard_the_change_is_not_told_again() -> TestResult {
    let Some(project) = Project::start().await? else {
        return Ok(());
    };
    let api = project.monitor("API", None).await?;
    let web = project.monitor("Web", None).await?;
    // Its rules post it to C_ALL only.
    let checkout = project.monitor("Checkout", None).await?;

    project
        .messaging
        .post_messages_together(&WorkspaceMessagesOfMany {
            messages: vec![moved(&api, "API", "Offline"), moved(&web, "Web", "Offline")],
            except_where_heard: Some((checkout, vec![WorkspaceUpdateKind::StateChanges])),
            ..WorkspaceMessagesOfMany::default()
        })
        .await;

    let posted = project.posted();
    assert!(of(&posted, "C_ALL").is_empty(), "{posted:#?}");
    let api_only = of(&posted, "C_API");
    assert_eq!(api_only.len(), 1, "{posted:#?}");
    assert!(
        api_only[0].contains("API alone changed to Offline"),
        "{api_only:#?}"
    );
    Ok(())
}

/// A message that is more than a line said the same way everywhere - here, said its own way in
/// Slack - is posted alone, as its record's own; the others are still said together.
#[tokio::test]
async fn a_message_said_its_own_way_is_posted_alone() -> TestResult {
    let Some(project) = Project::start().await? else {
        return Ok(());
    };
    let api = project.monitor("API", None).await?;
    let web = project.monitor("Web", None).await?;
    let search = project.monitor("Search", None).await?;
    let mut own_way = moved(&api, "API", "Offline");
    own_way.message.markdown_by_workspace_type = vec![(
        WorkspaceType::Slack,
        "API went down, in Slack's words".to_string(),
    )];

    project
        .messaging
        .post_messages_together(&WorkspaceMessagesOfMany {
            messages: vec![
                own_way,
                moved(&web, "Web", "Offline"),
                moved(&search, "Search", "Offline"),
            ],
            ..WorkspaceMessagesOfMany::default()
        })
        .await;

    let posted = project.posted();
    let everything = of(&posted, "C_ALL");
    assert_eq!(everything.len(), 2, "{posted:#?}");
    assert!(
        everything
            .iter()
            .any(|text| text.contains("API went down, in Slack's words")),
        "{everything:#?}"
    );
    let together = everything
        .iter()
        .find(|text| text.contains("2 Monitors"))
        .ok_or("Web and Search are not said together")?;
    assert!(!together.contains("monitor API"), "{together}");
    let api_only = of(&posted, "C_API");
    assert_eq!(api_only.len(), 1, "{posted:#?}");
    assert!(api_only[0].contains("in Slack's words"), "{api_only:#?}");
    Ok(())
}
