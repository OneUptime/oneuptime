//! What one change made to many records is said as, in Slack, Microsoft Teams and Mattermost:
//! one message in each channel about the records it would have heard of, rather than one each
//! (Node's `sendWorkspaceMarkdownNotificationsTogether`, #12330).

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessageOfMany, WorkspaceMessaging,
    WorkspaceRecord, WorkspaceSaidOfMany,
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
                    if method == "chat.postMessage" {
                        let channel = sent["channel"].as_str().unwrap_or_default();
                        posts.lock().push((channel.to_string(), sent.to_string()));
                    }
                    Json(json!({ "ok": true, "ts": "1700000000.000100" }))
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
    let mut rule = json!({
        "shouldPostToExistingChannel": true,
        "existingChannelIds": [channel],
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

/// A channel whose rule matches several of the monitors hears of them in one message, a channel
/// that hears of one alone reads that monitor's own, and a change to another status is another
/// message. Nobody hears of a monitor twice.
#[tokio::test]
async fn a_channel_hears_once_of_every_record_it_would_have_heard_of() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (slack_url, posts) = start_slack().await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "together-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(&pool)
    .await?;
    let token = json!({
        "projectId": project.to_string(),
        "workspaceType": "Slack",
        "workspaceProjectId": "T_ACME",
        "authToken": "xoxb-acme",
        "miscData": {},
    });
    service
        .create(
            find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?,
            token.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    rule(&pool, project, "C_ALL", None).await?;
    rule(&pool, project, "C_API", Some("API")).await?;
    // Every monitor has a status.
    let operational: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus"
             ("version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
           VALUES (1, $1, 'Operational', $2, '#2ab57d', 1, TRUE) RETURNING "_id""#,
    )
    .bind(project)
    .bind(format!("operational-{}", Uuid::new_v4().simple()))
    .fetch_one(&pool)
    .await?;

    let mut said = Vec::new();
    for (name, state) in [
        ("API", "Offline"),
        ("Web", "Offline"),
        ("Search", "Degraded"),
    ] {
        let monitor: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "Monitor"
                 ("version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, $2, $3, 'Manual', $4) RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .bind(format!("m-{}", Uuid::new_v4().simple()))
        .bind(operational)
        .fetch_one(&pool)
        .await?;
        let record = WorkspaceRecord::new(
            project.to_string(),
            WorkspaceEventType::Monitor,
            monitor.to_string(),
        );
        said.push(WorkspaceMessageOfMany {
            message: WorkspaceMessage::new(record, format!("{name} alone changed to {state}")),
            say_together_as: state.to_string(),
            of_many: WorkspaceSaidOfMany {
                before_count: "Changed the State of **".to_string(),
                after_count: format!(" Monitors** to **{state}**:"),
                item: format!("monitor {name}"),
            },
        });
    }
    let messaging =
        LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://oneuptime.test")
            .with_slack_client(SlackClient::new(slack_url, false));
    messaging.post_messages_together(&said).await;

    let posted = std::mem::take(&mut *posts.lock());
    let of = |channel: &str| -> Vec<&str> {
        posted
            .iter()
            .filter(|(posted_in, _)| posted_in == channel)
            .map(|(_, text)| text.as_str())
            .collect()
    };
    let everything = of("C_ALL");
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

    let api_only = of("C_API");
    assert_eq!(api_only.len(), 1, "{api_only:#?}");
    assert!(
        api_only[0].contains("API alone changed to Offline"),
        "{api_only:#?}"
    );
    Ok(())
}
