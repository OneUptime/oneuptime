//! `WorkspaceNotificationSummary:SendSummary`, run as the worker runs it, against local fakes
//! of Slack's Web API, Microsoft Graph and the Bot Framework: a due summary is built from the
//! project's records of its window as its type, items and filters ask, and posted in each of
//! its channels - the channel found by its name, the bot joined to it - with a Notification
//! Log per channel; its next send moves on its own clock, and `lastSentAt` only when a
//! channel got it; one that cannot be sent as it is set up says so and stays moved on. One job
//! sends the summaries of every project: what ends one of them on a panic holds up none of the
//! others.

use crate::fixtures::{deps, run_job, TestResult, WriteHooks};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, Utc};
use ou_db_pg::{find_table, InteractionProps};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_runtime::job_failures::heard;
use ou_workers::execution::JobDeadline;
use ou_workers::workspace_summary::{SummarySendError, SummarySender};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const JOB: &str = "WorkspaceNotificationSummary:SendSummary";
const TEAM: &str = "11111111-1111-1111-1111-111111111111";

/// What a fake was asked: each call's name, and its body.
#[derive(Default)]
struct Calls(Mutex<Vec<(String, Value)>>);

impl Calls {
    fn push(&self, name: impl Into<String>, body: Value) {
        self.0.lock().push((name.into(), body));
    }

    fn of(&self, name: &str) -> Vec<Value> {
        self.0
            .lock()
            .iter()
            .filter(|(called, _)| called == name)
            .map(|(_, body)| body.clone())
            .collect()
    }
}

fn parse(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(body)
                .map(|(key, value)| (key.into_owned(), Value::String(value.into_owned())))
                .collect::<Map<String, Value>>(),
        )
    })
}

/// A Slack workspace whose bot sees `#ops`, which it is not in, and `#dev`, which is archived
/// by the time it is posted in.
async fn slack(
    State(calls): State<Arc<Calls>>,
    Path(method): Path<String>,
    body: Bytes,
) -> Response {
    let body = parse(&body);
    calls.push(method.as_str(), body.clone());
    Json(match method.as_str() {
        "conversations.list" if body.get("cursor").is_none() => json!({
            "ok": true,
            "channels": [{ "id": "C_DEV", "name": "dev", "is_private": false }],
            "response_metadata": { "next_cursor": "page-2" }
        }),
        "conversations.list" => json!({
            "ok": true,
            "channels": [{ "id": "C_OPS", "name": "Ops", "is_private": false }],
            "response_metadata": { "next_cursor": "" }
        }),
        "conversations.members" => json!({ "ok": true, "members": ["U_SOMEBODY"] }),
        "conversations.join" => json!({ "ok": true }),
        "chat.postMessage" if body["channel"] == "C_DEV" => {
            json!({ "ok": false, "error": "is_archived" })
        }
        "chat.postMessage" => {
            json!({ "ok": true, "ts": "1700000000.000200", "channel": body["channel"] })
        }
        _ => json!({ "ok": false, "error": "unknown_method" }),
    })
    .into_response()
}

async fn serve(app: Router) -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

async fn fake_slack(calls: &Arc<Calls>) -> Result<String, Box<dyn std::error::Error>> {
    let app = Router::new()
        .route("/api/{method}", post(slack))
        .with_state(Arc::clone(calls));
    Ok(format!("{}/api", serve(app).await?))
}

/// What the app of `deps` posts through: the fake Slack at `slack_url`, and the Microsoft
/// Teams fake at `teams_url`.
fn posts(deps: &ExecutorDeps, slack_url: &str, teams_url: Option<&str>) -> WorkspaceBotPosts {
    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = teams_url.map(str::to_string);
    teams.graph_origin_override = teams_url.map(str::to_string);
    WorkspaceBotPosts::new(deps.pool.clone(), Arc::clone(&deps.service))
        .with_slack_client(SlackClient::new(slack_url, false))
        .with_teams_client(teams)
        .with_teams_app(TeamsAppCredentials {
            client_id: Some("app-1".to_string()),
            client_secret: Some("secret".to_string()),
            tenant_id: Some("bot-tenant".to_string()),
        })
}

fn sender(deps: &ExecutorDeps, posts: WorkspaceBotPosts) -> SummarySender {
    SummarySender::new(
        deps.pool.clone(),
        Arc::clone(&deps.service),
        posts,
        "https://oneuptime.example.com/dashboard",
    )
}

/// A project, its incident states and severities, and its incidents: INC-1 of two days ago,
/// acknowledged by Ada 10 minutes in and resolved by her after 70, which she entered a day later,
/// the last state first; INC-2 of five hours ago, open; INC-3 of ten days ago, outside a week's
/// window.
struct Seeded {
    project: Uuid,
    ada: Uuid,
    critical: Uuid,
    incidents: Vec<Uuid>,
}

async fn insert_named(
    pool: &PgPool,
    table: &str,
    project: Uuid,
    name: &str,
    more: &[(&str, Value)],
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let mut columns = String::new();
    let mut values = String::new();
    for (column, value) in more {
        columns.push_str(&format!(r#", "{column}""#));
        values.push_str(&format!(", {value}"));
    }
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "slug", "color", "createdAt", "updatedAt", "version"{columns})
           VALUES ($1, $2, $3, $4, '#000000', NOW(), NOW(), 1{values})"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
        .execute(pool)
        .await?;
    Ok(id)
}

async fn seed(pool: &PgPool, now: DateTime<Utc>) -> Result<Seeded, Box<dyn std::error::Error>> {
    let (project, ada) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Payments', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("payments-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'ada@acme.test', 'Ada Lovelace', $2, NOW(), NOW(), 1)"#,
    )
    .bind(ada)
    .bind(format!("ada-{}", ada.simple()))
    .execute(pool)
    .await?;
    let mut states = Vec::new();
    for (order, name, ack, resolved) in [
        (1, "Identified", false, false),
        (2, "Acknowledged", true, false),
        (3, "Resolved", false, true),
    ] {
        states.push(
            insert_named(
                pool,
                "IncidentState",
                project,
                name,
                &[
                    ("order", json!(order)),
                    ("isAcknowledgedState", json!(ack)),
                    ("isResolvedState", json!(resolved)),
                ],
            )
            .await?,
        );
    }
    let critical = insert_named(
        pool,
        "IncidentSeverity",
        project,
        "Critical",
        &[("order", json!(1))],
    )
    .await?;
    let minor = insert_named(
        pool,
        "IncidentSeverity",
        project,
        "Minor",
        &[("order", json!(2))],
    )
    .await?;
    let declared = now - Duration::days(2);
    let mut incidents = Vec::new();
    for (number, title, created, severity, state) in [
        (1, "Checkout [is] down", declared, critical, states[2]),
        (
            2,
            "Search is slow",
            now - Duration::hours(5),
            minor,
            states[0],
        ),
        (
            3,
            "Old outage",
            now - Duration::days(10),
            critical,
            states[2],
        ),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "description", "incidentNumber",
                   "incidentNumberWithPrefix", "incidentSeverityId", "currentIncidentStateId",
                   "declaredAt", "createdAt", "updatedAt", "version", "slug")
               VALUES ($1, $2, $3, '', $4, $5, $6, $7, $8, $8, NOW(), 1, gen_random_uuid()::text)"#,
        )
        .bind(id)
        .bind(project)
        .bind(title)
        .bind(number)
        .bind(format!("INC-{number}"))
        .bind(severity)
        .bind(state)
        .bind(created)
        .execute(pool)
        .await?;
        incidents.push(id);
    }
    for (state, minutes) in [(states[0], 0), (states[1], 10), (states[2], 70)] {
        sqlx::query(
            r#"INSERT INTO "IncidentStateTimeline" ("_id", "projectId", "incidentId", "incidentStateId",
                   "createdByUserId", "startsAt", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, $7, NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(incidents[0])
        .bind(state)
        .bind(ada)
        .bind(declared + Duration::minutes(minutes))
        .bind(declared + Duration::days(1) - Duration::minutes(minutes))
        .execute(pool)
        .await?;
    }
    Ok(Seeded {
        project,
        ada,
        critical,
        incidents,
    })
}

async fn connect(deps: &ExecutorDeps, project: Uuid, workspace: &str, misc: Value) -> TestResult {
    let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
    let mut row = Map::new();
    row.insert("projectId".into(), json!(project.to_string()));
    row.insert("workspaceType".into(), json!(workspace));
    row.insert("workspaceProjectId".into(), json!("T0ACME"));
    row.insert("authToken".into(), json!("xoxb-summary-token"));
    row.insert("miscData".into(), misc);
    deps.service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(())
}

/// A daily summary of a week's incidents, due at `due`.
struct Summary<'a> {
    workspace: &'a str,
    items: Value,
    channels: Value,
    filters: Option<Value>,
    team_name: Option<&'a str>,
}

impl Summary<'_> {
    async fn insert(
        &self,
        pool: &PgPool,
        project: Uuid,
        due: DateTime<Utc>,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationSummary" ("_id", "projectId", "name", "workspaceType",
                   "summaryType", "recurringInterval", "numberOfDaysOfData", "channelNames", "summaryItems",
                   "filters", "filterCondition", "teamName", "nextSendAt", "sendFirstReportAt", "isEnabled",
                   "timezone", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Weekly incidents', $3, 'Incident', $4, 7, $5, $6, $7, 'All', $8, $9, $9, TRUE,
                   'UTC', NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project)
        .bind(self.workspace)
        .bind(json!({
            "_type": "Recurring",
            "value": { "intervalType": "Day", "intervalCount": { "_type": "PositiveNumber", "value": 1 } }
        }))
        .bind(&self.channels)
        .bind(&self.items)
        .bind(&self.filters)
        .bind(self.team_name)
        .bind(due)
        .execute(pool)
        .await?;
        Ok(id)
    }
}

/// When a summary last reached a channel, and when it goes out next.
async fn sends(
    pool: &PgPool,
    id: Uuid,
) -> Result<(Option<DateTime<Utc>>, Option<DateTime<Utc>>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "lastSentAt", "nextSendAt" FROM "WorkspaceNotificationSummary" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

/// A project's Notification Logs, by channel: the channel, its id, the message, the status,
/// why, what was sent, and who sent it.
async fn logs(pool: &PgPool, project: Uuid) -> Result<Vec<Value>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "channelName", "channelId", "threadId", "actionType", "status", "statusMessage",
                  "message", "userId"
           FROM "WorkspaceNotificationLog" WHERE "projectId" = $1
           ORDER BY "channelName" COLLATE "C" NULLS FIRST"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let text = |column: &str| row.try_get::<Option<String>, _>(column);
            Ok(json!({
                "channel": text("channelName")?,
                "channelId": text("channelId")?,
                "thread": text("threadId")?,
                "action": text("actionType")?,
                "status": text("status")?,
                "why": text("statusMessage")?,
                "message": text("message")?,
                "user": row.try_get::<Option<Uuid>, _>("userId")?.map(|id| id.to_string()),
            }))
        })
        .collect()
}

/// The texts of a Slack message's blocks, a line each.
fn slack_text(message: &Value) -> String {
    message["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block.pointer("/text/text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn a_due_summary_is_built_as_it_asks_and_posted_in_each_channel_it_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let now = Utc::now();
    let seeded = seed(&pool, now).await?;
    connect(
        &deps,
        seeded.project,
        "Slack",
        json!({ "botUserId": "U_BOT" }),
    )
    .await?;
    let calls = Arc::new(Calls::default());
    let slack_url = fake_slack(&calls).await?;
    let due = now - Duration::minutes(1);
    let id = Summary {
        workspace: "Slack",
        items: json!(["All"]),
        // The same channel twice, as the Dashboard's edit form once saved a list.
        channels: json!(" #ops, OPS , dev, missing"),
        filters: None,
        team_name: None,
    }
    .insert(&pool, seeded.project, due)
    .await?;
    let deps = {
        let posts = posts(&deps, &slack_url, None);
        deps.with_workspace_bot_posts(posts)
    };

    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 1);

    // The bot joins the channel it is not in, then posts; a channel named twice gets it once.
    assert_eq!(
        calls.of("conversations.join"),
        [json!({ "channel": "C_OPS" }), json!({ "channel": "C_DEV" })]
    );
    let messages = calls.of("chat.postMessage");
    assert_eq!(messages.len(), 2);
    let message = &messages[0];
    assert_eq!(message["channel"], "C_OPS");
    assert_eq!(message["unfurl_links"], false);
    assert_eq!(message.get("text"), None);
    let day = |at: DateTime<Utc>| at.format("%b %-d, %Y").to_string();
    assert_eq!(message["blocks"][0]["type"], "header");
    let text = slack_text(message);
    let expected = [
        format!(
            "Incident Summary — {} to {}",
            day(now - Duration::days(7)),
            day(now)
        ),
        "*Total:* 2 incidents  ·  *Open:* 1  ·  *Resolved:* 1".to_string(),
        "*By Severity:*  Minor: *1*  ·  Critical: *1*".to_string(),
        "*By State:*  Identified: *1*  ·  Resolved: *1*".to_string(),
        "*MTTA (Mean Time to Acknowledge):*  *10m*  _(1 acknowledged)_".to_string(),
        "*MTTR (Mean Time to Resolve):*  *1h 10m*  _(1 resolved)_".to_string(),
        format!(
            "http://localhost/dashboard/{}/incidents/{}",
            seeded.project, seeded.incidents[0]
        ),
        "Severity: *Critical*  ·  State: *Resolved*".to_string(),
        "Ack: *Ada Lovelace* in 10m  ·  Resolved: *Ada Lovelace* in 1h 10m".to_string(),
        "_Not yet acknowledged_  ·  _Not yet resolved_".to_string(),
        "_Sent by OneUptime  •  Weekly incidents_".to_string(),
    ];
    for line in expected {
        assert!(text.contains(&line), "{line}\nis not in\n{text}");
    }
    assert!(!text.contains("Old outage"), "outside the window: {text}");

    let label = "Incident summary \"Weekly incidents\"";
    assert_eq!(
        logs(&pool, seeded.project).await?,
        [
            json!({
                "channel": "#ops", "channelId": "C_OPS", "thread": "1700000000.000200",
                "action": "SendMessage", "status": "Success", "why": "Summary sent successfully",
                "message": format!("{label} sent to channel \"#ops\""), "user": null
            }),
            json!({
                "channel": "dev", "channelId": "C_DEV", "thread": null,
                "action": "SendMessage", "status": "Error",
                "why": "The Slack channel is archived. Unarchive it in Slack, or pick another channel. Slack said: is_archived.",
                "message": format!("Failed to send {label} to channel \"dev\""), "user": null
            }),
            json!({
                "channel": "missing", "channelId": null, "thread": null,
                "action": "SendMessage", "status": "Error",
                "why": "The Slack channel #missing was not found. If it is a private channel, invite OneUptime's bot to it in Slack.",
                "message": format!("Failed to send {label} to channel \"missing\""), "user": null
            }),
        ]
    );
    let (last_sent, next_send) = sends(&pool, id).await?;
    assert!(last_sent.is_some_and(|at| at >= now), "a channel got it");
    assert_eq!(
        next_send.map(|at| at.timestamp_millis()),
        Some((due + Duration::days(1)).timestamp_millis()),
        "a day on, on the summary's own clock"
    );

    // Moved on: nothing is due.
    let again = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(again.records_processed, 0);
    assert_eq!(calls.of("chat.postMessage").len(), 2);
    Ok(())
}

/// People outside the project may read a channel, so a summary gives nobody's address there, and
/// calls somebody who is only invited what their invitation does.
#[tokio::test]
async fn a_summary_tells_a_channel_nobodys_address() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let now = Utc::now();
    let seeded = seed(&pool, now).await?;
    connect(
        &deps,
        seeded.project,
        "Slack",
        json!({ "botUserId": "U_BOT" }),
    )
    .await?;
    let calls = Arc::new(Calls::default());
    let slack_url = fake_slack(&calls).await?;
    for (change, named) in [
        (r#"UPDATE "User" SET "name" = '' WHERE "_id" = $1"#, "ada"),
        (
            r#"WITH team AS (
                   INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   SELECT gen_random_uuid(), 1, "projectId", 'SRE', 'sre' FROM "Incident" LIMIT 1
                   RETURNING "_id", "projectId"
               )
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName")
               SELECT 1, team."projectId", team."_id", $1, FALSE, ' A. Lovelace ' FROM team"#,
            "A. Lovelace",
        ),
        (
            r#"UPDATE "User" SET "deletedAt" = now() WHERE "_id" = $1"#,
            "Somebody",
        ),
        (
            r#"UPDATE "IncidentStateTimeline" SET "createdByUserId" = NULL WHERE "createdByUserId" = $1"#,
            "System",
        ),
    ] {
        sqlx::query(change).bind(seeded.ada).execute(&pool).await?;
        let id = Summary {
            workspace: "Slack",
            items: json!(["All"]),
            channels: json!(["ops"]),
            filters: None,
            team_name: None,
        }
        .insert(&pool, seeded.project, now)
        .await?;
        sender(&deps, posts(&deps, &slack_url, None))
            .send_summary(id, None, false, now)
            .await?;
        let text = calls
            .of("chat.postMessage")
            .last()
            .map(slack_text)
            .unwrap_or_default();
        let line = format!("Ack: *{named}* in 10m  ·  Resolved: *{named}* in 1h 10m");
        assert!(text.contains(&line), "{line}\nis not in\n{text}");
        assert!(!text.contains('@'), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn conditions_keep_the_records_they_match_by_severity_owner_and_monitor_label() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let now = Utc::now();
    let seeded = seed(&pool, now).await?;
    connect(
        &deps,
        seeded.project,
        "Slack",
        json!({ "botUserId": "U_BOT" }),
    )
    .await?;
    let calls = Arc::new(Calls::default());
    let slack_url = fake_slack(&calls).await?;
    // INC-2 is Ada's, and about a monitor labelled "eu".
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId", "isOwnerNotified", "version")
           VALUES ($1, $2, $3, $4, TRUE, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(seeded.project)
    .bind(seeded.incidents[1])
    .bind(seeded.ada)
    .execute(&pool)
    .await?;
    let label = insert_named(&pool, "Label", seeded.project, "eu", &[]).await?;
    let up = [("priority", json!(1))];
    let up = insert_named(&pool, "MonitorStatus", seeded.project, "Up", &up).await?;
    let monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Search API', $3, 'Manual', $4, NOW(), NOW(), 1)"#,
    )
    .bind(monitor)
    .bind(seeded.project)
    .bind(format!("search-{}", monitor.simple()))
    .bind(up)
    .execute(&pool)
    .await?;
    for (sql, left, right) in [
        (
            r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#,
            monitor,
            label,
        ),
        (
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#,
            seeded.incidents[1],
            monitor,
        ),
    ] {
        sqlx::query(sql)
            .bind(left)
            .bind(right)
            .execute(&pool)
            .await?;
    }
    let due = now - Duration::minutes(1);
    let mut kept = Vec::new();
    for condition in [
        json!({ "checkOn": "Incident Severity", "conditionType": "Contains Any", "value": [seeded.critical.to_string()] }),
        json!({ "checkOn": "Incident Owner", "conditionType": "Contains Any", "value": [seeded.ada.to_string()] }),
        json!({ "checkOn": "Monitor Labels", "conditionType": "Contains Any", "value": [label.to_string()] }),
    ] {
        let id = Summary {
            workspace: "Slack",
            items: json!(["Total Count", "Resources Affected", "List with Links"]),
            channels: json!(["ops"]),
            filters: Some(json!([condition])),
            team_name: None,
        }
        .insert(&pool, seeded.project, due)
        .await?;
        sender(&deps, posts(&deps, &slack_url, None))
            .send_summary(id, None, false, now)
            .await?;
        let text = calls
            .of("chat.postMessage")
            .last()
            .map(slack_text)
            .unwrap_or_default();
        assert!(text.contains("*Total:* 1 incident  ·"), "{text}");
        // What was not asked for is not said.
        assert!(
            !text.contains("MTTA") && !text.contains("By Severity"),
            "{text}"
        );
        kept.push((
            text.contains("Checkout"),
            text.contains("Search is slow"),
            text.contains("*Resources Affected (1):*  Search API"),
        ));
    }
    assert_eq!(
        kept,
        [
            (true, false, false),
            (false, true, true),
            (false, true, true)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_summary_that_cannot_be_sent_says_why_and_stays_moved_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let now = Utc::now();
    let seeded = seed(&pool, now).await?;
    let calls = Arc::new(Calls::default());
    let slack_url = fake_slack(&calls).await?;
    let due = now - Duration::minutes(1);
    let summary = |items: Value| Summary {
        workspace: "Slack",
        items,
        channels: json!(["ops"]),
        filters: None,
        team_name: None,
    };
    // Nothing to include; and one of a project that is not connected to Slack.
    let empty = summary(json!([]))
        .insert(&pool, seeded.project, due)
        .await?;
    let not_connected = summary(json!(["Total Count"]))
        .insert(&pool, seeded.project, due)
        .await?;
    let deps = {
        let posts = posts(&deps, &slack_url, None);
        deps.with_workspace_bot_posts(posts)
    };

    run_job(&deps, JOB, JobDeadline::none()).await?;

    assert!(calls.0.lock().is_empty(), "Slack is not asked");
    for id in [empty, not_connected] {
        let (last_sent, next_send) = sends(&pool, id).await?;
        assert_eq!(last_sent, None);
        assert_eq!(
            next_send.map(|at| at.timestamp_millis()),
            Some((due + Duration::days(1)).timestamp_millis())
        );
    }
    let label = "Incident summary \"Weekly incidents\"";
    assert_eq!(
        logs(&pool, seeded.project).await?,
        [
            json!({
                "channel": null, "channelId": null, "thread": null, "action": "SendMessage",
                "status": "Error", "why": "The summary has no items picked under What to Include.",
                "message": format!("Failed to send {label}"), "user": null
            }),
            json!({
                "channel": "ops", "channelId": null, "thread": null, "action": "SendMessage",
                "status": "Error",
                "why": "This project is not connected to Slack. Please ask a Project Admin to connect Slack in Project Settings > Workspace > Slack.",
                "message": format!("Failed to send {label} to channel \"ops\""), "user": null
            }),
        ]
    );
    Ok(())
}

/// The summary of another project was due at 23:00 in New York, and is next on the last day a date
/// can hold. Its channel gets nothing, and the log that would say so ends on a panic.
#[tokio::test]
async fn a_summary_that_ends_on_a_panic_holds_up_no_other_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let other = Uuid::new_v4();
    let hooks = Arc::new(WriteHooks {
        panic_on_create: Some(("projectId", other.to_string())),
        ..WriteHooks::default()
    });
    let (deps, _cache) = deps(&pool, vec![("WorkspaceNotificationLog", hooks)]);
    let now = Utc::now();
    let seeded = seed(&pool, now).await?;
    let bot = json!({ "botUserId": "U_BOT" });
    connect(&deps, seeded.project, "Slack", bot).await?;
    let calls = Arc::new(Calls::default());
    let slack_url = fake_slack(&calls).await?;
    let summary = || Summary {
        workspace: "Slack",
        items: json!(["Total Count"]),
        channels: json!(["ops"]),
        filters: None,
        team_name: None,
    };
    let due = now - Duration::minutes(1);
    let ordinary = summary().insert(&pool, seeded.project, due).await?;

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Other', $2, 1)"#,
    )
    .bind(other)
    .bind(format!("other-{}", other.simple()))
    .execute(&pool)
    .await?;
    let new_york: ou_tz::Tz = "America/New_York".parse()?;
    let day = now.with_timezone(&new_york).date_naive() - Duration::days(1);
    let late = NaiveTime::from_hms_opt(23, 0, 0).ok_or("no such time")?;
    let first = new_york.moment_of(day.and_time(late));
    let far_off = summary().insert(&pool, other, first).await?;
    sqlx::query(
        r#"UPDATE "WorkspaceNotificationSummary"
           SET "timezone" = 'America/New_York', "recurringInterval" = $2 WHERE "_id" = $1"#,
    )
    .bind(far_off)
    .bind(json!({
        "_type": "Recurring",
        "value": { "intervalType": "Day", "intervalCount": (NaiveDate::MAX - day).num_days() }
    }))
    .execute(&pool)
    .await?;
    let deps = {
        let posts = posts(&deps, &slack_url, None);
        deps.with_workspace_bot_posts(posts)
    };

    let (ran, failed) = heard(run_job(&deps, JOB, JobDeadline::none())).await;
    assert_eq!(ran?.records_processed, 1);
    assert_eq!(calls.of("chat.postMessage").len(), 1);
    let (last_sent, next) = sends(&pool, ordinary).await?;
    assert!(last_sent.is_some_and(|at| at >= now), "a channel got it");
    let tomorrow = (due + Duration::days(1)).timestamp_millis();
    assert_eq!(next.map(|at| at.timestamp_millis()), Some(tomorrow));

    // The other one's run says so, and it is due no more before the calendar ends.
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].count, 1);
    assert!(failed[0].first_error.contains("no such sum"), "{failed:?}");
    let (last_sent, next) = sends(&pool, far_off).await?;
    assert_eq!((last_sent, next), (None, Some(ou_tz::latest())));
    Ok(())
}

async fn token(State(calls): State<Arc<Calls>>, Path(tenant): Path<String>) -> Json<Value> {
    calls.push(format!("token:{tenant}"), Value::Null);
    Json(json!({ "access_token": format!("{tenant}.token"), "expires_in": 3600 }))
}

async fn graph(State(calls): State<Arc<Calls>>, Path(path): Path<String>) -> Response {
    calls.push(format!("graph:{path}"), Value::Null);
    let teams = format!("teams/{TEAM}");
    let answer = match path.as_str() {
        "teams" => json!({ "value": [{ "id": TEAM, "displayName": "Engineering" }] }),
        path if path == format!("{teams}/channels") => json!({ "value": [
            { "id": "19:ops@thread.tacv2", "displayName": "Ops", "membershipType": "standard" },
            { "id": "19:shared@thread.tacv2", "displayName": "Partners", "membershipType": "shared" }
        ]}),
        path if path == format!("{teams}/installedApps") => {
            json!({ "value": [{ "id": "1", "teamsApp": { "externalId": "app-1" } }] })
        }
        _ => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": { "code": "NotFound", "message": "Not here." } })),
            )
                .into_response()
        }
    };
    Json(answer).into_response()
}

async fn activity(
    State(calls): State<Arc<Calls>>,
    Path(conversation): Path<String>,
    body: Bytes,
) -> Json<Value> {
    calls.push(format!("activity:{conversation}"), parse(&body));
    Json(json!({ "id": "activity-9" }))
}

/// A Microsoft Teams summary names its team by name, in a team the app was added to; the test
/// says which channels did not get it, and its logs name who sent it.
#[tokio::test]
async fn a_test_in_teams_posts_a_card_and_says_why_each_other_channel_got_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let now = Utc::now();
    let seeded = seed(&pool, now).await?;
    let calls = Arc::new(Calls::default());
    let teams_url = serve(
        Router::new()
            .route("/{tenant}/oauth2/v2.0/token", post(token))
            .route("/v1.0/{*path}", get(graph))
            .route(
                "/v3/conversations/{conversation}/activities",
                post(activity),
            )
            .with_state(Arc::clone(&calls)),
    )
    .await?;
    // The connection's teams were read before Engineering was made.
    connect(
        &deps,
        seeded.project,
        "MicrosoftTeams",
        json!({
            "botId": "app-1",
            "availableTeams": { "other": { "id": "22222222-2222-2222-2222-222222222222", "name": "Sales" } },
            "installedTeams": { "19:team": {
                "graphTeamId": TEAM, "teamsThreadId": "19:team", "name": "Engineering", "serviceUrl": teams_url
            } }
        }),
    )
    .await?;
    let id = Summary {
        workspace: "MicrosoftTeams",
        items: json!(["Total Count"]),
        channels: json!(["Ops", "Partners", "Nowhere"]),
        filters: None,
        team_name: Some(" engineering "),
    }
    .insert(&pool, seeded.project, now)
    .await?;

    let refused = sender(&deps, posts(&deps, "http://127.0.0.1:9", Some(&teams_url)))
        .send_summary(id, Some(seeded.ada), true, now)
        .await;

    let shared = "\"Partners\" is a shared channel, and Microsoft Teams does not allow bots to post in shared channels. Please pick a standard or private channel instead.";
    let missing = "Channel \"Nowhere\" was not found in this Microsoft Teams team. It may have been renamed or deleted.";
    assert_eq!(
        refused,
        Err(SummarySendError::TestNotPosted {
            message: format!("The test summary was not posted in 2 of its 3 channels. Partners: {shared} Nowhere: {missing}"),
            channels: vec![
                json!({ "channelName": "Ops", "isPosted": true }),
                json!({ "channelName": "Partners", "isPosted": false, "reason": shared }),
                json!({ "channelName": "Nowhere", "isPosted": false, "reason": missing }),
            ],
        })
    );
    let cards = calls.of("activity:19:ops@thread.tacv2");
    assert_eq!(cards.len(), 1);
    let card = &cards[0]["attachments"][0]["content"];
    assert_eq!(card["version"], "1.5");
    assert_eq!(card["body"][0]["size"], "Large");
    assert_eq!(
        card["body"][2],
        json!({
            "type": "TextBlock", "wrap": true, "markdown": true,
            "text": "**Total:** 2 incidents  ·  **Open:** 1  ·  **Resolved:** 1"
        })
    );
    // The teams read again are kept on the connection for the next look.
    let kept: Option<Value> = sqlx::query_scalar(
        r#"SELECT "miscData"->'availableTeams' FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1"#,
    )
    .bind(seeded.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        kept,
        Some(json!({ TEAM: { "id": TEAM, "name": "Engineering" } }))
    );
    let logs = logs(&pool, seeded.project).await?;
    assert_eq!(logs.len(), 3);
    let posted = logs
        .iter()
        .find(|log| log["channel"] == "Ops")
        .ok_or("Ops has a log")?;
    assert_eq!(posted["why"], "Test summary sent successfully");
    assert_eq!(posted["thread"], "activity-9");
    assert!(logs.iter().all(|log| log["user"] == seeded.ada.to_string()));
    let (last_sent, _) = sends(&pool, id).await?;
    assert_eq!(last_sent, None, "a test is no send of the summary");
    Ok(())
}
