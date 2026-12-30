//! What OneUptime does in a record's Slack, Microsoft Teams, Mattermost and Matrix channels
//! (Node's `WorkspaceNotificationRuleService`), on a fresh copy of the schema (`OU_TEST_PG_URL`;
//! skipped without it), against one local fake that answers as the four of them do. The requests
//! sent are pinned, and what is kept of them: the record's channels, Notification Logs and the
//! messages edited later.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, OnCallRunAlarm, OnCallRunEnding, OnCallRunMessage,
    OnCallRunReader, PlaybookApproval, WaitingPosts, WorkspaceChannelNameSource,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageBlocks,
    WorkspaceMessaging, WorkspaceRecord, WorkspaceType, WorkspaceUpdateKind,
    RECORD_FOLLOW_UP_QUEUE,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::playbook_approval::ApprovalSigningKey;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_notifications::ComingRecord;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT: &str = "11111111-2222-4333-8444-555555555555";
const TEAM: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const MM_TEAM: &str = "mmteamaaaaaaaaaaaaaaaaaaaa";

// ---------------------------------------------------------------- the fake

#[derive(Debug, Clone)]
struct Call {
    method: String,
    path: String,
    body: Value,
}

#[derive(Debug, Default)]
struct Workspaces {
    calls: Vec<Call>,
    /// Channel names that exist already.
    taken: Vec<String>,
    /// The answer of a path that contains the text, instead of the usual one.
    refusals: Vec<(String, u16, Value)>,
    /// What a channel's topic is, and who set it.
    topic: (String, String),
    /// Optional artificial delay on Slack channel creation to test concurrency and project isolation (#21687).
    slack_create_delay: Duration,
    /// Optional artificial delay on Slack post delivery to test FIFO ordering behind `post_message_soon`.
    slack_post_delay: Duration,
    next: u32,
}

type Shared = Arc<Mutex<Workspaces>>;

async fn answer(State(shared): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8_lossy()
        .to_string();
    if method == Method::POST && path == "/api/conversations.create" {
        let delay = shared.lock().slack_create_delay;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
    if method == Method::POST && path == "/api/chat.postMessage" {
        let delay = shared.lock().slack_post_delay;
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(key, value)| (key.to_string(), json!(value)))
                .collect(),
        )
    });
    let mut state = shared.lock();
    state.calls.push(Call {
        method: method.to_string(),
        path: path.clone(),
        body: body.clone(),
    });
    if let Some((_, status, answer)) = state
        .refusals
        .iter()
        .find(|(of, ..)| format!("{method} {path}").contains(of.as_str()))
    {
        let status = StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return (status, Json(answer.clone())).into_response();
    }
    state.next += 1;
    let next = state.next;
    let is_taken = |name: &Value| state.taken.iter().any(|taken| json!(taken) == *name);
    let ok = |answer: Value| Json(answer).into_response();
    match (method.as_str(), path.as_str()) {
        ("POST", "/api/conversations.create") if is_taken(&body["name"]) => {
            ok(json!({ "ok": false, "error": "name_taken" }))
        }
        ("POST", "/api/conversations.create") => ok(
            json!({ "ok": true, "channel": { "id": format!("C{next}"), "name": body["name"] } }),
        ),
        ("POST", "/api/conversations.info") => ok(json!({ "ok": true, "channel": {
            "id": body["channel"], "name": format!("name-of-{}", body["channel"].as_str().unwrap_or_default()),
            "topic": { "value": state.topic.0, "creator": state.topic.1 },
        } })),
        ("POST", "/api/conversations.list") => ok(json!({ "ok": true, "channels": [
            { "id": "C_OPS", "name": "ops" }, { "id": "C_EXEC", "name": "exec" },
        ] })),
        ("POST", "/api/conversations.members") => ok(json!({ "ok": true, "members": ["U_BOT"] })),
        ("POST", "/api/users.lookupByEmail") => ok(if body["email"] == "bob@acme.test" {
            json!({ "ok": true, "user": { "id": "U_BOB" } })
        } else {
            json!({ "ok": false, "error": "users_not_found" })
        }),
        ("POST", "/api/users.info") => ok(json!({ "ok": true, "user": { "name": "valeria" } })),
        ("POST", "/api/chat.postMessage") => {
            ok(json!({ "ok": true, "channel": body["channel"], "ts": format!("{next}.1") }))
        }
        ("POST", slack) if slack.starts_with("/api/") && !slack.starts_with("/api/v4/") => {
            ok(json!({ "ok": true }))
        }
        ("POST", token) if token.ends_with("/oauth2/v2.0/token") => {
            ok(json!({ "access_token": "fresh", "expires_in": 3599 }))
        }
        ("POST", create) if create.starts_with("/v1.0/teams/") && create.ends_with("/channels") => {
            ok(json!({ "id": format!("19:channel{next}@thread.tacv2"), "displayName": body["displayName"] }))
        }
        ("GET", channels) if channels.starts_with("/v1.0/teams/") && channels.ends_with("/channels") => {
            ok(json!({ "value": [{ "id": "19:ops@thread.tacv2", "displayName": "ops" }] }))
        }
        ("GET", channel) if channel.contains("/channels/19:") => {
            ok(json!({ "displayName": "inc-42", "membershipType": "standard" }))
        }
        ("GET", roster) if roster.ends_with("/pagedmembers") => ok(json!({ "members": [
            { "aadObjectId": "aad-ana", "email": "ana@acme.test", "name": "Ana Lee" },
        ] })),
        ("POST", activity) if activity.starts_with("/v3/conversations/") => {
            ok(json!({ "id": format!("activity-{next}") }))
        }
        ("POST", "/api/v4/channels") if is_taken(&body["name"]) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "id": "store.sql_channel.save_channel.exists.app_error", "message": "taken" })),
        )
            .into_response(),
        ("POST", "/api/v4/channels") => ok(json!({
            "id": format!("mmchannel{next:a>17}"), "name": body["name"], "type": body["type"],
            "team_id": body["team_id"],
        })),
        ("GET", channel) if channel.ends_with("/channels/name/ops") => ok(json!({
            "id": "mmopsaaaaaaaaaaaaaaaaaaaaa", "name": "ops", "type": "O", "team_id": MM_TEAM,
        })),
        ("GET", channel) if channel.starts_with("/api/v4/channels/") => ok(json!({
            "id": channel.rsplit('/').next(), "name": "inc-42", "type": "O", "header": state.topic.0,
        })),
        ("POST", "/api/v4/posts") => ok(json!({ "id": format!("mmpost{next:a>20}") })),
        ("POST", "/_matrix/client/v3/createRoom") => {
            ok(json!({ "room_id": format!("!room{next}:hs.test") }))
        }
        ("PUT", send) if send.contains("/send/m.room.message/") => {
            ok(json!({ "event_id": format!("$event{next}") }))
        }
        _ => ok(json!({})),
    }
}

// ------------------------------------------------------------- the project

struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    engine: LiveWorkspaceMessaging,
    workspaces: Shared,
    base: String,
    project: Uuid,
    /// The states of the project's incidents, by name.
    states: [(&'static str, Uuid); 3],
    severity: Uuid,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let workspaces = Shared::default();
        let app = Router::new()
            .fallback(answer)
            .with_state(Arc::clone(&workspaces));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: "record-channels-secret".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(base.clone());
        teams.graph_origin_override = Some(base.clone());
        let engine =
            LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://ou.test")
                .with_slack_client(SlackClient::new(format!("{base}/api"), false))
                .with_teams_client(teams)
                .with_teams_app(TeamsAppCredentials::from_settings(|name| {
                    Some(
                        match name {
                            "MICROSOFT_TEAMS_APP_CLIENT_ID" => "app-id",
                            "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => "app-secret",
                            _ => TENANT,
                        }
                        .to_string(),
                    )
                }))
                .with_ssrf_policy(SsrfPolicy {
                    allow_private_networks: true,
                    allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
                    ..SsrfPolicy::default()
                })
                .with_topic_settle_time(Duration::ZERO);
        let project = Uuid::new_v4();
        let states = ["Identified", "Acknowledged", "Resolved"].map(|name| (name, Uuid::new_v4()));
        let world = Self {
            _database: database,
            pool,
            service,
            engine,
            workspaces,
            base,
            project,
            states,
            severity: Uuid::new_v4(),
        };
        world
            .execute(format!(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{project}', 1, 'Acme', 'acme')"#
            ))
            .await?;
        for (order, (name, id)) in states.iter().enumerate() {
            world
                .execute(format!(
                    r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                           "color", "order", "isCreatedState", "isAcknowledgedState",
                           "isResolvedState")
                       VALUES ('{id}', 1, '{project}', '{name}', '{id}', '#ff0000', {order},
                               {}, {}, {})"#,
                    order == 0,
                    order == 1,
                    order == 2,
                ))
                .await?;
        }
        world
            .execute(format!(
                r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                       "color", "order")
                   VALUES ('{}', 1, '{project}', 'Critical', 'critical', '#ff0000', 1)"#,
                world.severity
            ))
            .await?;
        Ok(Some(world))
    }

    async fn execute(&self, sql: String) -> TestResult {
        sqlx::query(AssertSqlSafe(sql)).execute(&self.pool).await?;
        Ok(())
    }

    async fn connect(&self, workspace: &str) -> TestResult {
        let (token, project_id, misc_data) = match workspace {
            "Slack" => (
                "xoxb".to_string(),
                "T_ACME",
                json!({ "botUserId": "U_BOT" }),
            ),
            "MicrosoftTeams" => (
                "graph".to_string(),
                TENANT,
                json!({
                    "botId": "app-id",
                    "teamId": TEAM,
                    "installedTeams": { TEAM: {
                        "graphTeamId": TEAM, "teamsThreadId": "19:team@thread.tacv2",
                        "name": "Ops", "serviceUrl": self.base,
                    } },
                }),
            ),
            "Mattermost" => (
                json!({ "serverUrl": self.base, "accessToken": "mm", "teamId": MM_TEAM })
                    .to_string(),
                "mm",
                json!({}),
            ),
            _ => (
                json!({ "homeserverUrl": self.base, "accessToken": "mx" }).to_string(),
                "mx",
                json!({}),
            ),
        };
        self.create(
            "WorkspaceProjectAuthToken",
            json!({
                "projectId": self.project, "workspaceType": workspace, "authToken": token,
                "workspaceProjectId": project_id, "miscData": misc_data,
            }),
        )
        .await
    }

    async fn create(&self, table: &str, row: Value) -> TestResult {
        let table = find_table(table).ok_or("no such table")?;
        let row: Map<String, Value> = row.as_object().cloned().unwrap_or_default();
        self.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        Ok(())
    }

    async fn rule(&self, workspace: &str, rule: Value) -> TestResult<Uuid> {
        self.rule_about("Incident", workspace, rule).await
    }

    async fn rule_about(&self, event_type: &str, workspace: &str, rule: Value) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
                   "eventType", "workspaceType", "notificationRule")
               VALUES ($1, 1, $2, 'War room', $3, $4, $5)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(event_type)
        .bind(workspace)
        .bind(rule)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Somebody of the project, with the account they connected in Slack.
    async fn person(&self, name: &str, email: &str, slack: Option<&str>) -> TestResult<Uuid> {
        let (id, project) = (Uuid::new_v4(), self.project);
        self.execute(format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ('{id}', 1, '{name}', '{email}', '{id}')"#
        ))
        .await?;
        let team = Uuid::new_v4();
        self.execute(format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team}', 1, '{project}', 'Team of {name}', '{team}')"#
        ))
        .await?;
        self.execute(format!(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ('{}', 1, '{project}', '{team}', '{id}', TRUE)"#,
            Uuid::new_v4()
        ))
        .await?;
        if let Some(account) = slack {
            self.create(
                "WorkspaceUserAuthToken",
                json!({
                    "projectId": project, "userId": id, "workspaceType": "Slack",
                    "workspaceUserId": account, "authToken": "xoxp", "miscData": {},
                }),
            )
            .await?;
        }
        Ok(id)
    }

    async fn incident(&self, title: &str) -> TestResult<WorkspaceRecord> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId",
                   "incidentSeverityId", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, 42, 'INC-42', $5, $6, NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(title)
        .bind(id.to_string())
        .bind(self.states[0].1)
        .bind(self.severity)
        .execute(&self.pool)
        .await?;
        Ok(WorkspaceRecord::new(
            self.project.to_string(),
            WorkspaceEventType::Incident,
            id.to_string(),
        ))
    }

    async fn move_to(&self, incident: &WorkspaceRecord, state: &str) -> TestResult {
        let (_, state) = self
            .states
            .iter()
            .find(|(name, _)| *name == state)
            .ok_or("no such state")?;
        self.execute(format!(
            r#"UPDATE "Incident" SET "currentIncidentStateId" = '{state}' WHERE "_id" = '{}'"#,
            incident.id
        ))
        .await
    }

    async fn open(&self, incident: &WorkspaceRecord) -> Vec<(String, String)> {
        let name = WorkspaceChannelNameSource::Numbered {
            number: 42,
            number_with_prefix: Some("INC-42".to_string()),
        };
        let opened = self
            .engine
            .open_record_channels(incident, &name, false)
            .await;
        self.engine
            .note_members_not_added(incident, &opened.members_not_added)
            .await;
        opened
            .channels
            .into_iter()
            .map(|channel| (channel.id, channel.name))
            .collect()
    }

    /// The bodies sent to a path that contains `path`, in order.
    fn sent(&self, path: &str) -> Vec<Value> {
        self.calls(path).into_iter().map(|call| call.body).collect()
    }

    fn calls(&self, path: &str) -> Vec<Call> {
        self.workspaces
            .lock()
            .calls
            .iter()
            .filter(|call| format!("{} {}", call.method, call.path).contains(path))
            .cloned()
            .collect()
    }

    fn forget_calls(&self) {
        self.workspaces.lock().calls.clear();
    }

    /// Waits for what is done in the background.
    async fn sent_soon(&self, path: &str) -> Vec<Value> {
        for _ in 0..200 {
            let sent = self.sent(path);
            if !sent.is_empty() {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Vec::new()
    }

    /// Notification Logs, as "action status channel: status message".
    async fn logs(&self) -> TestResult<Vec<String>> {
        let rows = sqlx::query(
            r#"SELECT "actionType", "status", "channelName", "statusMessage"
               FROM "WorkspaceNotificationLog" ORDER BY "createdAt""#,
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let text = |column: &str| -> Result<String, sqlx::Error> {
                    Ok(row
                        .try_get::<Option<String>, _>(column)?
                        .unwrap_or_default())
                };
                Ok(format!(
                    "{} {} {}: {}",
                    text("actionType")?,
                    text("status")?,
                    text("channelName")?,
                    text("statusMessage")?
                ))
            })
            .collect()
    }

    async fn channels_kept(&self, incident: &WorkspaceRecord) -> TestResult<Value> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "postUpdatesToWorkspaceChannels" FROM "Incident" WHERE "_id" = '{}'"#,
            incident.id
        )))
        .fetch_one(&self.pool)
        .await?)
    }
}

/// A Slack message's words.
fn words(message: &Value) -> String {
    message["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| {
            block["text"]["text"]
                .as_str()
                .or_else(|| block["elements"][0]["text"].as_str())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A Slack message's buttons, by what each says.
fn buttons(message: &Value) -> Vec<String> {
    message["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "actions")
        .flat_map(|block| block["elements"].as_array().cloned().unwrap_or_default())
        .filter_map(|button| button["text"]["text"].as_str().map(str::to_string))
        .collect()
}

/// What the menu after a Slack message's buttons offers.
fn menu(message: &Value) -> Vec<String> {
    let blocks = message["blocks"].as_array().into_iter().flatten();
    let elements = blocks.filter_map(|block| block["elements"].as_array());
    let options = elements
        .flatten()
        .filter_map(|element| element["options"].as_array());
    options
        .flatten()
        .filter_map(|option| option["text"]["text"].as_str().map(str::to_string))
        .collect()
}

/// The menu of an incident's card.
const INCIDENT_MENU: [&str; 5] = [
    "⚠️ Change Severity",
    "➡️ Change Incident State",
    "👤 Assign Role",
    "📟 Page Someone",
    "📝 Edit Custom Fields",
];

fn created(incident: &WorkspaceRecord, text: &str) -> WorkspaceMessage {
    let mut message = WorkspaceMessage::new(incident.clone(), text);
    message.announces_record = true;
    message.update_kinds = Some(vec![WorkspaceUpdateKind::Created]);
    message.blocks = vec![WorkspaceMessageBlocks::CreatedCard];
    message
}

// --------------------------------------------------------------- the tests

#[tokio::test]
async fn a_matching_rule_opens_the_channel_and_adds_its_people() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let ana = world
        .person("Ana Lee", "ana@acme.test", Some("U_ANA"))
        .await?;
    let bob = world.person("Bob Ray", "bob@acme.test", None).await?;
    let cy = world.person("Cy Dow", "cy@acme.test", None).await?;
    let stranger = Uuid::new_v4();
    let severity = world.severity.to_string();
    let critical = json!({
        "shouldCreateNewChannel": true,
        "newChannelTemplateName": "Prod-",
        "inviteUsersToNewChannel": [ana, bob, cy, stranger],
        "filterCondition": "All",
        "filters": [{
            "checkOn": "Incident Severity", "conditionType": "Contains Any", "value": [severity],
        }],
    });
    let rule = world.rule("Slack", critical).await?;
    // A rule the incident does not match, and one that shares the first one's channel.
    world
        .rule(
            "Slack",
            json!({
                "shouldCreateNewChannel": true, "newChannelTemplateName": "other-",
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident Labels", "conditionType": "Contains Any",
                    "value": [Uuid::new_v4()],
                }],
            }),
        )
        .await?;
    let sharing = world
        .rule(
            "Slack",
            json!({ "shouldCreateNewChannel": true, "newChannelTemplateName": "prod-" }),
        )
        .await?;
    world.workspaces.lock().taken = vec!["prod-inc-42".to_string()];

    let incident = world.incident("Checkout is <!channel> down").await?;
    let told = ToldWorkflows::install(&world.pool);
    let opened = world.open(&incident).await;

    // The name was taken, so the next one was asked for.
    let names: Vec<Value> = world
        .sent("/api/conversations.create")
        .into_iter()
        .map(|body| body["name"].clone())
        .collect();
    assert_eq!(names, ["prod-inc-42", "prod-inc-42-2"]);
    assert_eq!(opened.len(), 1);
    let (channel, name) = &opened[0];
    assert_eq!(name, "prod-inc-42-2");
    assert_eq!(
        world.channels_kept(&incident).await?,
        json!([{
            "id": channel, "name": name, "workspaceType": "Slack",
            "notificationRuleId": rule, "notificationRuleIds": [rule, sharing],
        }])
    );
    // Ana by the account she connected, Bob by his address; nobody who is not a member.
    let invited: Vec<Value> = world
        .sent("/api/conversations.invite")
        .into_iter()
        .map(|body| body["users"].clone())
        .collect();
    assert_eq!(invited, ["U_ANA", "U_BOB"]);
    // Cy was not found, which the channel is told.
    let note = words(&world.sent("/api/chat.postMessage")[0]);
    assert!(
        note.starts_with("👥 *Cy Dow* could not be added to this channel"),
        "{note}"
    );
    assert!(
        note.contains(
            "/user-settings/slack-integration?connectAccount=true|Connect Slack account>"
        ),
        "{note}"
    );
    // The topic says where the incident stands, and what was typed tells nobody.
    assert_eq!(
        world.sent("/api/conversations.setTopic")[0]["topic"],
        "Critical · Identified · Checkout is &lt;!channel&gt; down"
    );
    assert_eq!(
        world.logs().await?,
        [
            "CreateChannel Success prod-inc-42-2: Channel created successfully",
            "InviteUser Success prod-inc-42-2: User invited to channel successfully",
            "InviteUser Success prod-inc-42-2: User invited to channel successfully",
        ]
    );
    // The workflows that wait for each of them start, and those that wait for the incident once
    // it knows its channels.
    assert_eq!(told.created("WorkspaceNotificationLog").len(), 3);
    assert_eq!(
        told.columns_updated("Incident"),
        ["postUpdatesToWorkspaceChannels"]
    );
    // Opened once: a second run of the job leaves the record as it is.
    world.forget_calls();
    assert!(world.open(&incident).await.is_empty());
    assert!(world.sent("/api/conversations.create").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_refused_channel_is_logged_and_the_record_knows_it_has_none() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    world.workspaces.lock().refusals = vec![(
        "/api/conversations.create".to_string(),
        200,
        json!({ "ok": false, "error": "restricted_action" }),
    )];
    let incident = world.incident("Down").await?;
    assert!(world.open(&incident).await.is_empty());
    assert_eq!(world.channels_kept(&incident).await?, json!([]));
    let logs = world.logs().await?;
    assert_eq!(logs.len(), 1);
    assert!(
        logs[0].starts_with("CreateChannel Error inc-42: "),
        "{logs:?}"
    );
    // It is not asked again with every message about the record.
    world.forget_calls();
    let mut message = WorkspaceMessage::new(incident, "More.");
    message.update_kinds = Some(vec![WorkspaceUpdateKind::Edits]);
    assert!(world.engine.post_message(&message).await.is_empty());
    assert!(world.sent("/api/conversations.create").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_rule_that_matches_later_opens_its_channel_then() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let acknowledged = world.states[1].1.to_string();
    world
        .rule(
            "Slack",
            json!({
                "shouldCreateNewChannel": true, "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident State", "conditionType": "Contains Any",
                    "value": [acknowledged],
                }],
            }),
        )
        .await?;
    let incident = world.incident("Checkout is down").await?;
    assert!(world.open(&incident).await.is_empty());
    assert_eq!(world.channels_kept(&incident).await?, json!([]));

    world.move_to(&incident, "Acknowledged").await?;
    let mut message = WorkspaceMessage::new(incident.clone(), "👀 Changed the state.");
    message.update_kinds = Some(vec![WorkspaceUpdateKind::StateChanges]);
    let posted = world.engine.post_message(&message).await;
    assert_eq!(posted.len(), 1);
    let said: Vec<String> = world
        .sent("/api/chat.postMessage")
        .iter()
        .map(words)
        .collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[0].starts_with(&format!(
            "📌 This channel is for *<https://ou.test/dashboard/{}/incidents/{}|Incident INC-42>*: Checkout is down",
            incident.project_id, incident.id
        )),
        "{}",
        said[0]
    );
    assert!(
        said[0].contains("matched the rule *War room*"),
        "{}",
        said[0]
    );
    assert!(said[1].contains("Changed the state."), "{}", said[1]);
    // And only once.
    world.engine.post_message(&message).await;
    assert_eq!(world.sent("/api/conversations.create").len(), 1);
    Ok(())
}

#[tokio::test]
async fn messages_wait_for_the_created_card_and_it_follows_the_record() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    world
        .rule(
            "Slack",
            json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "#ops, exec",
                    "updatesToPost": ["ResolvedAndReopened"] }),
        )
        .await?;
    let valeria = world
        .person("Valeria", "valeria@acme.test", Some("U_VAL"))
        .await?;
    let incident = world.incident("Checkout is down").await?;
    let key = record_created_follow_up_key(&incident).ok_or("no key")?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key")
           VALUES ($1, '{"jobName": "RecordCreatedFollowUp"}', 'running', $2)"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .execute(&world.pool)
    .await?;

    // An owner is added while the incident is being created: the line waits.
    let mut owner = WorkspaceMessage::new(incident.clone(), "👤 Added **Ana** as the owner.");
    owner.update_kinds = Some(vec![WorkspaceUpdateKind::Owners]);
    owner.author_user_id = Some(valeria.to_string());
    assert!(world.engine.post_message(&owner).await.is_empty());
    assert!(world.sent("/api/chat.postMessage").is_empty());

    world.open(&incident).await;
    world
        .engine
        .post_message(&created(&incident, "#### 🚨 Incident INC-42 Created:"))
        .await;
    world.engine.post_held_messages(&incident).await?;

    let posts = world.sent("/api/chat.postMessage");
    let places: Vec<&str> = posts
        .iter()
        .filter_map(|post| post["channel"].as_str())
        .collect();
    let own = world.channels_kept(&incident).await?[0]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert_eq!(places, [own.as_str(), "C_OPS", "C_EXEC", own.as_str()]);
    assert_eq!(posts[0]["text"], "🚨 Incident INC-42 Created");
    assert_eq!(
        buttons(&posts[0]),
        [
            "👀 Acknowledge Incident",
            "✅ Resolve Incident",
            "📄 Add Note",
            "🔗 View Incident"
        ]
    );
    assert_eq!(menu(&posts[0]), INCIDENT_MENU);
    // The line opens with who added the owner, by their name in Slack.
    assert!(
        words(&posts[3]).starts_with("👤 @valeria added *Ana* as the owner."),
        "{}",
        words(&posts[3])
    );
    // Nothing waits any more: the next line goes out at once.
    assert_eq!(world.engine.post_message(&owner).await.len(), 1);

    // Acknowledged, the cards say so and offer what is left to do.
    world.forget_calls();
    world.move_to(&incident, "Acknowledged").await?;
    world.engine.refresh_announcement_card(&incident).await;
    world.sent_soon("/api/chat.update").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let edits = world.sent("/api/chat.update");
    assert_eq!(edits.len(), 3, "each card");
    assert!(
        words(&edits[0]).contains("👀 Current State: *Acknowledged*"),
        "{}",
        words(&edits[0])
    );
    assert_eq!(
        buttons(&edits[0]),
        ["✅ Resolve Incident", "📄 Add Note", "🔗 View Incident"]
    );
    assert_eq!(menu(&edits[0]), INCIDENT_MENU);
    Ok(())
}

#[tokio::test]
async fn each_channel_hears_what_its_rules_chose_in_the_thread_they_ask_for() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({
                "shouldPostToExistingChannel": true, "existingChannelNames": "ops",
                "shouldPostUpdatesInThread": true, "shouldBroadcastKeyUpdatesInChannel": true,
            }),
        )
        .await?;
    let incident = world.incident("Checkout is down").await?;
    world.open(&incident).await;
    world
        .engine
        .post_message(&created(&incident, "Created"))
        .await;
    let mut note = WorkspaceMessage::new(incident.clone(), "📄 posted a note <!here>");
    note.update_kinds = Some(vec![WorkspaceUpdateKind::PrivateNotes]);
    world.engine.post_message(&note).await;
    let posts = world.sent("/api/chat.postMessage");
    assert_eq!(posts.len(), 2);
    assert!(posts[0].get("thread_ts").is_none());
    let root = posts[1]["thread_ts"].as_str().unwrap_or_default();
    assert!(root.ends_with(".1"), "{}", posts[1]);
    // Somebody of the team wrote the note: a mention in it calls whom it names (#17014).
    assert!(posts[1].to_string().contains("<!here>"), "{}", posts[1]);
    Ok(())
}

#[tokio::test]
async fn a_resolved_record_s_channel_is_archived_only_where_the_rule_says_so() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    for (prefix, archives) in [("keep-", false), ("gone-", true)] {
        world
            .rule(
                "Slack",
                json!({
                    "shouldCreateNewChannel": true, "newChannelTemplateName": prefix,
                    "archiveChannelAutomatically": archives,
                }),
            )
            .await?;
    }
    let incident = world.incident("Checkout is down").await?;
    let opened = world.open(&incident).await;
    let gone = opened
        .iter()
        .find(|(_, name)| name == "gone-inc-42")
        .map(|(id, _)| id.clone())
        .ok_or("no channel to archive")?;
    world.forget_calls();
    world
        .engine
        .archive_record_channels(&incident, "✅ Resolved. Archiving this channel.")
        .await;
    let archived: Vec<Value> = world
        .sent("/api/conversations.archive")
        .into_iter()
        .map(|body| body["channel"].clone())
        .collect();
    assert_eq!(archived, [gone.as_str()]);
    let last = world.sent("/api/chat.postMessage");
    assert_eq!(last.len(), 1);
    assert_eq!(last[0]["channel"], gone.as_str());
    Ok(())
}

#[tokio::test]
async fn people_who_join_the_record_join_the_channels_of_the_rules_that_add_them() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    for (prefix, invites) in [("with-", true), ("without-", false)] {
        world
            .rule(
                "Slack",
                json!({
                    "shouldCreateNewChannel": true, "newChannelTemplateName": prefix,
                    "shouldInviteOwnersToNewChannel": invites,
                }),
            )
            .await?;
    }
    let incident = world.incident("Checkout is down").await?;
    let opened = world.open(&incident).await;
    let ana = world
        .person("Ana Lee", "ana@acme.test", Some("U_ANA"))
        .await?;
    let cy = world.person("Cy Dow", "cy@acme.test", None).await?;
    let dan = world.person("Dan Fox", "dan@acme.test", None).await?;
    for person in [ana, cy, dan] {
        world
            .engine
            .invite_users(
                &incident,
                &[person.to_string()],
                WorkspaceInviteReason::Owners,
            )
            .await;
    }
    let with = opened
        .iter()
        .find(|(_, name)| name == "with-inc-42")
        .map(|(id, _)| id.clone())
        .ok_or("no such channel")?;
    let invites = world.sent("/api/conversations.invite");
    assert_eq!(invites, [json!({ "channel": with, "users": "U_ANA" })]);
    // One note in the channel, which names the next person too.
    let notes = world.sent("/api/chat.postMessage");
    assert_eq!(notes.len(), 1, "{notes:?}");
    let edited = world.sent("/api/chat.update");
    assert_eq!(edited.len(), 1);
    assert!(
        words(&edited[0]).starts_with("👥 *Cy Dow* and *Dan Fox* could not be added"),
        "{}",
        words(&edited[0])
    );
    Ok(())
}

#[tokio::test]
async fn a_topic_somebody_set_is_left_to_them() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let incident = world.incident("Checkout is down").await?;
    world.open(&incident).await;
    world.workspaces.lock().topic = (
        "Critical · Identified · Checkout is down".to_string(),
        "U_BOT".to_string(),
    );
    world.forget_calls();
    world.move_to(&incident, "Acknowledged").await?;
    world.engine.refresh_channel_topic(&incident).await;
    let set = world.sent_soon("/api/conversations.setTopic").await;
    assert_eq!(
        set[0]["topic"],
        "Critical · Acknowledged · Checkout is down"
    );

    world.workspaces.lock().topic = ("Bridge: 555-0100".to_string(), "U_ANA".to_string());
    world.forget_calls();
    world.move_to(&incident, "Resolved").await?;
    world.engine.refresh_channel_topic(&incident).await;
    world.sent_soon("/api/conversations.info").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(world.sent("/api/conversations.setTopic").is_empty());
    Ok(())
}

#[tokio::test]
async fn microsoft_teams_channels_are_opened_posted_in_and_tell_who_is_on_call() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("MicrosoftTeams").await?;
    let ana = world.person("Ana Lee", "ana@acme.test", None).await?;
    let schedule = Uuid::new_v4();
    world
        .execute(format!(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name",
                   "slug", "currentUserIdOnRoster")
               VALUES ('{schedule}', 1, '{}', 'Primary', 'primary', '{ana}')"#,
            world.project
        ))
        .await?;
    world
        .rule(
            "MicrosoftTeams",
            json!({
                "shouldCreateNewChannel": true, "inviteOnCallSchedulesToNewChannel": [schedule],
            }),
        )
        .await?;
    let incident = world.incident("Checkout is down").await?;
    let opened = world.open(&incident).await;
    assert_eq!(
        world.sent("POST /v1.0/teams/")[0],
        json!({
            "displayName": "inc-42", "description": "OneUptime notifications for inc-42",
            "membershipType": "standard",
        })
    );
    assert_eq!(world.channels_kept(&incident).await?[0]["teamId"], TEAM);
    let on_call = &world.sent("POST /v3/conversations/")[0];
    let card = &on_call["attachments"][0]["content"];
    assert_eq!(
        card["body"][0]["text"],
        "📟 On call now: <at>Ana Lee</at> (Primary)."
    );
    assert_eq!(card["msteams"]["entities"][0]["mentioned"]["id"], "aad-ana");

    world.forget_calls();
    let posted = world
        .engine
        .post_message(&created(&incident, "**Created**"))
        .await;
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].channel_id, opened[0].0);
    let card = world.sent("POST /v3/conversations/")[0]["attachments"][0]["content"].clone();
    assert_eq!(
        card["actions"][0],
        json!({
            "type": "Action.Submit", "title": "👀 Acknowledge Incident", "style": "positive",
            "data": { "action": "AcknowledgeIncident", "actionValue": incident.id },
        })
    );
    // A line about a change opens with who made it: Ana, who connected no Microsoft Teams
    // account, by her name as the Dashboard links it (#14709).
    world.forget_calls();
    let mut owner = WorkspaceMessage::new(incident.clone(), "👤 Added **Bo** as the owner.");
    owner.update_kinds = Some(vec![WorkspaceUpdateKind::Owners]);
    owner.author_user_id = Some(ana.to_string());
    assert_eq!(world.engine.post_message(&owner).await.len(), 1);
    let said = world.sent("POST /v3/conversations/")[0]["attachments"][0]["content"].to_string();
    assert!(said.contains("👤 [Ana Lee]("), "{said}");
    assert!(said.contains(") added **Bo** as the owner."), "{said}");
    // Edited where it is, as the record moves on.
    world.move_to(&incident, "Resolved").await?;
    world.engine.refresh_announcement_card(&incident).await;
    let edited = world.sent_soon("PUT /v3/conversations/").await;
    let card = &edited[0]["attachments"][0]["content"];
    assert!(
        card.to_string().contains("✅ Current State: **Resolved**"),
        "{card}"
    );
    // What is left to press: Add Note, which opens the note card, and the link. Teams shows the
    // rest behind three dots.
    let actions = card["actions"].as_array().into_iter().flatten();
    let (menu, buttons): (Vec<&Value>, Vec<&Value>) =
        actions.partition(|action| action["mode"] == "secondary");
    let titles = |actions: &[&Value]| -> Vec<String> {
        let titles = actions.iter().filter_map(|action| action["title"].as_str());
        titles.map(str::to_string).collect()
    };
    assert_eq!(
        titles(&buttons),
        ["📄 Add Note", "🔗 View Incident"],
        "{card}"
    );
    assert_eq!(titles(&menu), INCIDENT_MENU, "{card}");
    assert_eq!(
        card["actions"][0]["data"],
        json!({ "action": "ViewAddIncidentNote", "actionValue": incident.id })
    );
    let edit = &world.calls("PUT /v3/conversations/")[0].path;
    assert!(
        edit.contains(&format!(
            "{};messageid={}",
            opened[0].0, posted[0].message_id
        )),
        "{edit}"
    );
    Ok(())
}

#[tokio::test]
async fn mattermost_and_matrix_channels_are_opened_and_posted_in() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    for workspace in ["Mattermost", "Matrix"] {
        world.connect(workspace).await?;
        world
            .rule(workspace, json!({ "shouldCreateNewChannel": true }))
            .await?;
    }
    let incident = world.incident("Checkout is @channel down").await?;
    let opened = world.open(&incident).await;
    assert_eq!(opened.len(), 2, "{:?}", world.logs().await?);
    assert_eq!(
        world.sent("POST /api/v4/channels")[0],
        json!({ "team_id": MM_TEAM, "name": "inc-42", "display_name": "inc-42", "type": "O" })
    );
    // Nobody outside the room reads it, unless the connection says rooms are public.
    assert_eq!(
        world.sent("/createRoom")[0],
        json!({ "name": "inc-42", "preset": "private_chat", "visibility": "private" })
    );
    let posted = world
        .engine
        .post_message(&created(&incident, "**Checkout** is @channel down"))
        .await;
    assert_eq!(posted.len(), 2);
    let post = &world.sent("POST /api/v4/posts")[0];
    assert_eq!(post["channel_id"], opened[0].0.as_str());
    assert_eq!(
        post["message"],
        "**Checkout** is @\u{2060}channel down\n\n---"
    );
    assert_eq!(
        post["props"]["attachments"][0]["text"],
        format!(
            "[🔗 View Incident](https://ou.test/dashboard/{}/incidents/{})",
            incident.project_id, incident.id
        )
    );
    let event = &world.sent("/send/m.room.message/")[0];
    assert!(
        event["formatted_body"].as_str().is_some_and(
            |html| html.starts_with("<p><strong>Checkout</strong> is @channel down</p>")
        ),
        "{event}"
    );
    // Over, the one is archived and the other left.
    world
        .execute(
            r#"UPDATE "WorkspaceNotificationRule" SET "notificationRule" =
               "notificationRule" || '{"archiveChannelAutomatically": true}'::jsonb"#
                .to_string(),
        )
        .await?;
    world.engine.archive_record_channels(&incident, "Bye").await;
    assert_eq!(world.calls("DELETE /api/v4/channels/").len(), 1);
    assert_eq!(world.calls("/leave").len(), 1);
    Ok(())
}

// ------------------------------------------------ security playbook approvals

/// The installation's token signing key, which approval buttons are signed under.
const APPROVAL_SIGNING_KEY: &str =
    "4f3c2b1a09f8e7d6c5b4a39281706f5e4d3c2b1a09f8e7d6c5b4a39281706f5e";

/// The step results of the run [`playbook_run_waiting`] makes, its second step as `second`.
fn step_results(second: Value) -> Value {
    json!([
        { "stepId": "notify", "action": "Notify Case Owners", "status": "Succeeded" },
        second,
    ])
}

/// What the second step of [`playbook_run_waiting`]'s run proposes.
fn proposed_targets() -> Value {
    json!([
        { "type": "User", "value": "alice@acme.test", "reason": "Grouped On", "state": "Proposed" },
        { "type": "User", "value": "bob@acme.test", "reason": "Grouped On", "state": "Proposed" },
    ])
}

/// A case of the project, SC-7, with a playbook run that waits for approval of its second step,
/// which proposes two accounts: `(case, run, approver)`.
async fn playbook_run_waiting(world: &World) -> TestResult<(Uuid, Uuid, Uuid)> {
    let project = world.project;
    let [status, priority, case, run, starter, approver] = [(); 6].map(|()| Uuid::new_v4());
    for (user, name, email) in [
        (starter, "Sam Starter", "sam@acme.test"),
        (approver, "Ada Approver", "ada@acme.test"),
    ] {
        world
            .execute(format!(
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ('{user}', 1, '{name}', '{email}', '{user}')"#
            ))
            .await?;
    }
    world
        .execute(format!(
            r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug",
                   "color", "order", "isNewStatus")
               VALUES ('{status}', 1, '{project}', 'New', '{status}', '#ef4444', 1, TRUE)"#
        ))
        .await?;
    world
        .execute(format!(
            r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ('{priority}', 1, '{project}', 'High', '{priority}', '#f97316', 2)"#
        ))
        .await?;
    world
        .execute(format!(
            r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title",
                   "securityCaseStatusId", "securityCasePriorityId", "caseNumber",
                   "caseNumberWithPrefix")
               VALUES ('{case}', 1, '{project}', 'Credential stuffing', '{status}',
                       '{priority}', 7, 'SC-7')"#
        ))
        .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" ("_id", "version", "projectId", "securityCaseId",
               "playbookName", "status", "steps", "stepResults", "currentStepIndex",
               "triggeredByUserId")
           VALUES ($1, 1, $2, $3, 'Contain account takeover', 'Waiting for Approval', $4, $5, 1,
                   $6)"#,
    )
    .bind(run)
    .bind(project)
    .bind(case)
    .bind(json!([
        { "id": "notify", "action": "Notify Case Owners", "config": {} },
        { "id": "suspend", "action": "Suspend Okta User", "requiresApproval": true, "config": {} },
    ]))
    .bind(step_results(json!({
        "stepId": "suspend", "action": "Suspend Okta User", "status": "Waiting for Approval",
        "targets": proposed_targets(),
    })))
    .bind(starter)
    .execute(&world.pool)
    .await?;
    Ok((case, run, approver))
}

/// A Slack message's buttons: what each says, its value and the page it opens.
fn button_parts(message: &Value) -> Vec<(String, String, String)> {
    message["blocks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "actions")
        .flat_map(|block| block["elements"].as_array().cloned().unwrap_or_default())
        .map(|button| {
            let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
            (
                text(&button["text"]["text"]),
                text(&button["value"]),
                text(&button["url"]),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_playbook_step_s_approval_is_posted_signed_and_drawn_again_once_decided() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
               "eventType", "workspaceType", "notificationRule")
           VALUES ($1, 1, $2, 'Security approvals', 'Security Case', 'Slack', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(world.project)
    .bind(json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "ops" }))
    .execute(&world.pool)
    .await?;
    let (case, run, approver) = playbook_run_waiting(&world).await?;
    let engine = world
        .engine
        .clone()
        .with_approval_signing_key(ApprovalSigningKey::known(APPROVAL_SIGNING_KEY));
    let (project, run_id) = (world.project.to_string(), run.to_string());

    // Posted where the case's rules send approvals, saying what the step does and to whom, with
    // the decisions signed by this installation and the case one click away.
    let approval = PlaybookApproval {
        project_id: project.clone(),
        run_id: run_id.clone(),
        step_index: 1,
    };
    assert_eq!(engine.post_playbook_approval(&approval).await, 1);
    let posts = world.sent("/api/chat.postMessage");
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0]["channel"], "C_OPS");
    let said = words(&posts[0]);
    for words in [
        "Approval needed on",
        "Credential stuffing",
        "Contain account takeover",
        "Suspend the user in Okta",
        "alice@acme.test",
        "bob@acme.test",
        "Nothing it acts on is on your protected list.",
        "Can be undone: each one, with",
        "Unsuspend the user in Okta",
        "Approve Some lets you leave some out",
    ] {
        assert!(said.contains(words), "{words:?} in {said}");
    }
    let parts = button_parts(&posts[0]);
    let titles: Vec<&str> = parts.iter().map(|(title, ..)| title.as_str()).collect();
    assert_eq!(titles, ["Approve", "Approve Some…", "Reject", "Open Case"]);
    for (title, value, _) in &parts[..3] {
        assert!(value.starts_with("spa1."), "{title}: {value}");
    }
    assert_eq!(
        parts[3].2,
        format!("https://ou.test/dashboard/{project}/security-events/cases/{case}/playbook-runs")
    );
    let kept: Vec<String> = sqlx::query_scalar(
        r#"SELECT "messageKey" FROM "WorkspaceLiveMessage" WHERE "projectId" = $1"#,
    )
    .bind(world.project)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(kept, [format!("SecurityPlaybookApproval:{run_id}:1")]);

    // While the step waits, a refresh leaves the message as it is.
    world.forget_calls();
    engine.refresh_playbook_approvals(&project, &run_id).await;
    assert!(world.sent("/api/chat.update").is_empty());

    // Once it was approved and ran, every copy says who approved it and how the step went, with
    // no decision left to make.
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Completed', "stepResults" = $2
           WHERE "_id" = $1"#,
    )
    .bind(run)
    .bind(step_results(json!({
        "stepId": "suspend", "action": "Suspend Okta User", "status": "Succeeded",
        "completedAt": "2026-12-18T10:05:00.000Z",
        "approval": {
            "decision": "Approved", "decidedByUserId": approver.to_string(),
            "decidedAt": "2026-12-18T10:00:00.000Z",
        },
        "targets": proposed_targets(),
    })))
    .execute(&world.pool)
    .await?;
    engine.refresh_playbook_approvals(&project, &run_id).await;
    let updates = world.sent("/api/chat.update");
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["channel"], "C_OPS");
    let said = words(&updates[0]);
    for words in [
        "Approved by Ada Approver",
        "Done at",
        "Suspend the user in Okta",
        "Unsuspend the user in Okta",
    ] {
        assert!(said.contains(words), "{words:?} in {said}");
    }
    assert_eq!(buttons(&updates[0]), ["Open Case"]);
    Ok(())
}

/// Keeps a message of the second step's approval in Slack, or for a chat in Microsoft Teams, as
/// it was sent, remembering `data`.
async fn keep_copy(world: &World, run: Uuid, channel: &str, data: Value) -> TestResult {
    let is_chat = data["serviceUrl"].is_string();
    let (workspace, destination) = if is_chat {
        ("MicrosoftTeams", "Chat")
    } else {
        ("Slack", "Channel")
    };
    sqlx::query(
        r#"INSERT INTO "WorkspaceLiveMessage" ("_id", "version", "projectId", "workspaceType",
               "messageKey", "destinationType", "channelId", "channelName", "messageId",
               "contentHash", "messageData")
           VALUES ($1, 1, $2, $3, $4, $5, $6, '', '9.1', 'as-it-was-sent', $7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(world.project)
    .bind(workspace)
    .bind(format!("SecurityPlaybookApproval:{run}:1"))
    .bind(destination)
    .bind(channel)
    .bind(data)
    .execute(&world.pool)
    .await?;
    Ok(())
}

/// A person's own copy is edited where it was sent, in its language. One they deleted is not
/// posted again, as a channel's is, and one sent through a workspace the project is no longer
/// connected to is left as it is.
#[tokio::test]
async fn a_person_s_own_copy_is_edited_only_where_it_was_sent() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world.connect("MicrosoftTeams").await?;
    let (_, run, approver) = playbook_run_waiting(&world).await?;
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun" SET "status" = 'Queued', "stepResults" = $2
           WHERE "_id" = $1"#,
    )
    .bind(run)
    .bind(step_results(json!({
        "stepId": "suspend", "action": "Suspend Okta User", "status": "Pending",
        "approval": {
            "decision": "Approved", "decidedByUserId": approver.to_string(),
            "decidedAt": "2026-12-18T10:00:00.000Z",
        },
        "targets": proposed_targets(),
    })))
    .execute(&world.pool)
    .await?;
    let (project, run_id) = (world.project.to_string(), run.to_string());
    let own = |workspace: &str| {
        json!({
            "language": "de", "directMessageUserId": approver.to_string(),
            "workspaceProjectId": workspace,
        })
    };

    // Somebody deleted both: only the channel gets its copy back.
    keep_copy(&world, run, "D_DELETED", own("T_ACME")).await?;
    keep_copy(&world, run, "C_OPS", json!({})).await?;
    world.workspaces.lock().refusals.push((
        "/api/chat.update".to_string(),
        200,
        json!({ "ok": false, "error": "message_not_found" }),
    ));
    world
        .engine
        .refresh_playbook_approvals(&project, &run_id)
        .await;
    assert_eq!(world.sent("/api/chat.update").len(), 2);
    let posted = world.sent("/api/chat.postMessage");
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(posted[0]["channel"], "C_OPS");
    assert!(words(&posted[0]).contains("Approved by Ada Approver"));

    // Each edited where it was sent, and nowhere else.
    world.workspaces.lock().refusals.clear();
    world
        .execute(r#"DELETE FROM "WorkspaceLiveMessage""#.to_string())
        .await?;
    world.forget_calls();
    keep_copy(&world, run, "D_ADA", own("T_ACME")).await?;
    keep_copy(&world, run, "D_ELSEWHERE", own("T_BEFORE")).await?;
    let mut in_teams = own(TENANT);
    in_teams["serviceUrl"] = json!(format!("{}/emea", world.base));
    keep_copy(&world, run, "a:ada", in_teams).await?;
    world
        .engine
        .refresh_playbook_approvals(&project, &run_id)
        .await;
    let updates = world.sent("/api/chat.update");
    assert_eq!(updates.len(), 1, "{updates:?}");
    assert_eq!(updates[0]["channel"], "D_ADA");
    assert_eq!(
        updates[0]["text"],
        "Von Ada Approver um 10:00 UTC genehmigt Läuft jetzt."
    );
    assert_eq!(buttons(&updates[0]), ["Fall öffnen"]);
    let cards = world.sent("PUT /emea/v3/conversations/a:ada/activities/9.1");
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0]["summary"], updates[0]["text"]);
    assert!(world.sent("/api/chat.postMessage").is_empty());
    Ok(())
}

/// An approved step that had nothing to do is told as skipped, and why, in the words it has on the
/// case, by every copy of its message: while the run goes on, and once it is over.
#[tokio::test]
async fn an_approved_step_that_was_skipped_says_so_and_why() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let (_, run, approver) = playbook_run_waiting(&world).await?;
    let (project, run_id) = (world.project.to_string(), run.to_string());
    let own = json!({
        "language": "de", "directMessageUserId": approver.to_string(),
        "workspaceProjectId": "T_ACME",
    });
    for status in ["Running", "Succeeded"] {
        world
            .execute(r#"DELETE FROM "WorkspaceLiveMessage""#.to_string())
            .await?;
        world.forget_calls();
        keep_copy(&world, run, "C_OPS", json!({})).await?;
        keep_copy(&world, run, "D_ADA", own.clone()).await?;
        sqlx::query(
            r#"UPDATE "SecurityPlaybookRun" SET "status" = $2, "stepResults" = $3
               WHERE "_id" = $1"#,
        )
        .bind(run)
        .bind(status)
        .bind(step_results(json!({
            "stepId": "suspend", "action": "Suspend Okta User", "status": "Skipped",
            "completedAt": "2026-12-18T10:05:00.000Z",
            "message": "No user to act on: `alice@acme.test` is protected.",
            "approval": {
                "decision": "Approved", "decidedByUserId": approver.to_string(),
                "decidedAt": "2026-12-18T10:00:00.000Z",
            },
            "targets": proposed_targets(),
        })))
        .execute(&world.pool)
        .await?;
        world
            .engine
            .refresh_playbook_approvals(&project, &run_id)
            .await;

        let updates = world.sent("/api/chat.update");
        assert_eq!(updates.len(), 2, "{status}: {updates:?}");
        for (channel, says) in [
            (
                "C_OPS",
                "Approved by Ada Approver at 10:00 UTC Skipped at 10:05 UTC: No user to act on: alice@acme.test is protected.",
            ),
            (
                "D_ADA",
                "Von Ada Approver um 10:00 UTC genehmigt Übersprungen um 10:05 UTC: No user to act on: alice@acme.test is protected.",
            ),
        ] {
            let update = updates
                .iter()
                .find(|update| update["channel"] == channel)
                .ok_or(channel)?;
            assert_eq!(update["text"], says, "{status}");
            let said = words(update);
            assert!(
                said.contains(": No user to act on: `alice@acme.test` is protected."),
                "{status}: {said}"
            );
        }
    }
    Ok(())
}

// --------------------------------------------- the message that follows an on-call run

/// A run as the on-call domain reads it.
#[derive(Clone)]
struct Run {
    /// None once it is deleted.
    record: Option<WorkspaceRecord>,
    says: &'static str,
    alarm: Option<&'static str>,
    ended: Option<&'static str>,
}

/// Reads a run, and keeps how its messages said that it ended, each time they asked.
struct Reads {
    run: Run,
    told_as: Mutex<Vec<Option<String>>>,
}

#[async_trait]
impl OnCallRunReader for Reads {
    async fn read_run(
        &self,
        told_as: Option<&OnCallRunEnding>,
    ) -> Result<Option<OnCallRunMessage>, String> {
        let told_as = told_as.map(|ending| ending.outcome.clone());
        self.told_as.lock().push(told_as);
        let Run {
            record,
            says,
            alarm,
            ended,
        } = self.run.clone();
        Ok(Some(OnCallRunMessage {
            record,
            markdown: format!("**Primary** {says}"),
            text: format!("Primary {says}"),
            markdown_where_paged: format!("**Ana** {says}"),
            text_where_paged: format!("Ana {says}"),
            alarms: alarm
                .into_iter()
                .map(|alarm| OnCallRunAlarm {
                    key: alarm.to_owned(),
                    markdown: format!("⚠️ {alarm}"),
                    text: alarm.to_owned(),
                })
                .collect(),
            ending: ended.map(|outcome| OnCallRunEnding {
                outcome: outcome.to_owned(),
                detail: None,
            }),
        }))
    }
}

impl World {
    /// Draws the messages of the run `id`: how each reading was told that it ended.
    async fn draw(&self, id: Uuid, run: &Run) -> TestResult<Vec<Option<String>>> {
        let reads = Reads {
            run: run.clone(),
            told_as: Mutex::default(),
        };
        self.engine
            .draw_on_call_run(&self.project.to_string(), &id.to_string(), &reads)
            .await?;
        Ok(reads.told_as.into_inner())
    }

    /// How often a workspace was asked to post, edit or do anything else.
    fn call_count(&self) -> usize {
        self.workspaces.lock().calls.len()
    }
}

/// #17047: the run's message is posted once, in the thread of what says what its record is, and
/// edited there as the run goes. An alarm is a new message, which is posted once.
#[tokio::test]
async fn a_run_s_message_follows_it_in_the_record_s_thread_of_every_workspace() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    for workspace in ["Slack", "MicrosoftTeams", "Mattermost"] {
        world.connect(workspace).await?;
        world
            .rule(
                workspace,
                json!({
                    "shouldPostToExistingChannel": true, "existingChannelNames": "ops",
                    "shouldPostUpdatesInThread": true, "shouldBroadcastKeyUpdatesInChannel": true,
                }),
            )
            .await?;
    }
    let incident = world.incident("Checkout is down").await?;
    let first = world
        .engine
        .post_message(&created(&incident, "Created"))
        .await;
    assert_eq!(first.len(), 3, "{:?}", world.logs().await?);
    let root = |workspace: WorkspaceType| {
        first
            .iter()
            .find(|posted| posted.workspace_type == workspace)
            .map(|posted| posted.message_id.clone())
            .unwrap_or_default()
    };
    let slack = root(WorkspaceType::Slack);
    let teams = format!(
        "19:ops@thread.tacv2;messageid={}",
        root(WorkspaceType::MicrosoftTeams)
    );
    let mattermost = root(WorkspaceType::Mattermost);
    let post = "POST /api/chat.postMessage";
    let teams_post = "POST /v3/conversations/";
    let teams_words = |body: &Value| body["attachments"][0]["content"].to_string();

    world.forget_calls();
    let id = Uuid::new_v4();
    let mut run = Run {
        record: Some(incident.clone()),
        says: "is paging Ana",
        alarm: None,
        ended: None,
    };
    world.draw(id, &run).await?;
    let posted = world.sent(post);
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0]["channel"], "C_OPS");
    assert_eq!(posted[0]["thread_ts"], slack.as_str());
    assert!(posted[0].get("reply_broadcast").is_none(), "{}", posted[0]);
    assert_eq!(posted[0]["text"], "Primary is paging Ana");
    assert_eq!(words(&posted[0]), "*Primary* is paging Ana");
    let posted = world.calls(teams_post);
    assert_eq!(posted.len(), 1);
    assert!(posted[0].path.contains(&teams), "{}", posted[0].path);
    assert!(teams_words(&posted[0].body).contains("**Primary** is paging Ana"));
    let posted = world.sent("POST /api/v4/posts");
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0]["root_id"], mattermost.as_str());
    assert!(posted[0].to_string().contains("**Primary** is paging Ana"));

    // The next level: each message says so where it is.
    world.forget_calls();
    run.says = "is paging Bo";
    world.draw(id, &run).await?;
    let edited = world.sent("/api/chat.update");
    assert_eq!(edited.len(), 1);
    assert_eq!(edited[0]["channel"], "C_OPS");
    assert_eq!(edited[0]["text"], "Primary is paging Bo");
    assert_eq!(words(&edited[0]), "*Primary* is paging Bo");
    let edited = world.calls("PUT /v3/conversations/");
    assert_eq!(edited.len(), 1);
    assert!(edited[0].path.contains(&teams), "{}", edited[0].path);
    assert!(teams_words(&edited[0].body).contains("**Primary** is paging Bo"));
    let edited = world.sent("PUT /api/v4/posts/");
    assert_eq!(edited.len(), 1);
    assert!(edited[0].to_string().contains("**Primary** is paging Bo"));
    assert!(world.sent(post).is_empty() && world.sent(teams_post).is_empty());

    // Nothing new to say: nobody is asked.
    world.forget_calls();
    world.draw(id, &run).await?;
    assert_eq!(world.call_count(), 0);

    // Nobody acknowledged. Whoever does not read the thread hears of it in the channel, once.
    run.says = "ran out of people";
    run.alarm = Some("Nobody acknowledged INC-42");
    run.ended = Some("NobodyAcknowledged");
    assert_eq!(world.draw(id, &run).await?, [None]);
    let posted = world.sent(post);
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0]["text"], "Nobody acknowledged INC-42");
    assert_eq!(words(&posted[0]), "⚠️ Nobody acknowledged INC-42");
    assert_eq!(posted[0]["thread_ts"], slack.as_str());
    assert_eq!(posted[0]["reply_broadcast"], true);
    assert_eq!(world.sent("POST /api/v4/posts").len(), 1);
    assert_eq!(world.sent("/api/chat.update").len(), 1);

    // A run that is over is told as it was told first, and does not raise its alarm again.
    world.forget_calls();
    run.says = "ran out of people, and Bo's phone was off";
    run.ended = Some("RecordHandled");
    let told_as = world.draw(id, &run).await?;
    assert_eq!(told_as, [Some("NobodyAcknowledged".to_owned())]);
    assert!(world.sent(post).is_empty(), "{:?}", world.sent(post));
    assert_eq!(world.sent("/api/chat.update").len(), 1);
    Ok(())
}

/// #17047: a run starts as its record is created, and its message comes after the one that says
/// what the record is.
#[tokio::test]
async fn a_run_s_message_waits_for_the_message_that_says_what_its_record_is() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "ops",
                    "shouldPostUpdatesInThread": true }),
        )
        .await?;
    // This channel hears nothing of who is paged.
    world
        .rule(
            "Slack",
            json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "exec",
                    "updatesToPost": ["StateChanges"] }),
        )
        .await?;
    let incident = world.incident("Checkout is down").await?;
    let key = record_created_follow_up_key(&incident).ok_or("no key")?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key")
           VALUES ($1, '{"jobName": "RecordCreatedFollowUp"}', 'running', $2)"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .execute(&world.pool)
    .await?;
    let id = Uuid::new_v4();
    let run = Run {
        record: Some(incident.clone()),
        says: "is paging Ana",
        alarm: Some("Nobody is on call"),
        ended: None,
    };
    world.draw(id, &run).await?;
    let post = "POST /api/chat.postMessage";
    assert!(world.sent(post).is_empty());

    let first = world
        .engine
        .post_message(&created(&incident, "Created"))
        .await;
    world.engine.post_held_messages(&incident).await?;
    world.forget_calls();
    world.draw(id, &run).await?;
    let posted = world.sent(post);
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(posted[0]["channel"], "C_OPS");
    let root = first.iter().find(|posted| posted.channel_id == "C_OPS");
    assert_eq!(
        posted[0]["thread_ts"].as_str(),
        root.map(|root| root.message_id.as_str())
    );
    // It says itself what the alarm would: no second message does.
    world.forget_calls();
    world.draw(id, &run).await?;
    assert_eq!(world.call_count(), 0);
    Ok(())
}

/// #17047: where somebody paged from a chat, the message says what the page is about, and is
/// posted and edited there too, but for a channel that has the record's updates anyway.
#[tokio::test]
async fn a_run_s_message_is_where_somebody_paged_from_too() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "ops" }),
        )
        .await?;
    let incident = world.incident("Checkout is down").await?;
    for channel in ["C_OPS", "C_LUNCH"] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceLiveMessage" ("_id", "version", "projectId", "workspaceType",
                   "channelId", "destinationType", "messageId", "messageKey", "messageData")
               VALUES (gen_random_uuid(), 1, $1, 'Slack', $2, 'Channel', '', $3, $4)"#,
        )
        .bind(world.project)
        .bind(channel)
        .bind(format!("OnCallPageRequest:incident:{}", incident.id))
        .bind(json!({ "pagedByUserId": Uuid::new_v4() }))
        .execute(&world.pool)
        .await?;
    }
    let id = Uuid::new_v4();
    let mut run = Run {
        record: Some(incident),
        says: "is paging Bo",
        alarm: None,
        ended: None,
    };
    let post = "POST /api/chat.postMessage";
    let said = |messages: &[Value]| -> Vec<(String, String)> {
        messages
            .iter()
            .map(|message| {
                let channel = message["channel"].as_str().unwrap_or_default();
                (channel.to_owned(), words(message))
            })
            .collect()
    };
    let pair = |channel: &str, words: &str| (channel.to_owned(), words.to_owned());
    world.draw(id, &run).await?;
    assert_eq!(
        said(&world.sent(post)),
        [
            pair("C_OPS", "*Primary* is paging Bo"),
            pair("C_LUNCH", "*Ana* is paging Bo"),
        ]
    );
    assert_eq!(world.sent(post)[1]["text"], "Ana is paging Bo");

    world.forget_calls();
    run.says = "reached nobody";
    run.alarm = Some("Nobody was paged");
    world.draw(id, &run).await?;
    assert_eq!(
        said(&world.sent(post)),
        [
            pair("C_OPS", "⚠️ Nobody was paged"),
            pair("C_LUNCH", "⚠️ Nobody was paged"),
        ]
    );
    assert_eq!(
        said(&world.sent("/api/chat.update")),
        [
            pair("C_OPS", "*Primary* reached nobody"),
            pair("C_LUNCH", "*Ana* reached nobody"),
        ]
    );
    world.forget_calls();
    world.draw(id, &run).await?;
    assert_eq!(world.call_count(), 0);

    // Its record is deleted: the messages that are there say so, and no new one does.
    let is_deleted = Run {
        record: None,
        says: "stopped paging",
        alarm: None,
        ended: Some("RecordDeleted"),
    };
    world.draw(id, &is_deleted).await?;
    let mut edited = said(&world.sent("/api/chat.update"));
    edited.sort();
    assert_eq!(
        edited,
        [
            pair("C_LUNCH", "*Ana* stopped paging"),
            pair("C_OPS", "*Primary* stopped paging"),
        ]
    );
    assert!(world.sent(post).is_empty(), "{:?}", world.sent(post));
    world.forget_calls();
    world.draw(Uuid::new_v4(), &is_deleted).await?;
    assert_eq!(world.call_count(), 0);
    Ok(())
}

/// A condition of a rule: what it checks, how, a value that holds and one that does not.
type Condition = (&'static str, &'static str, Value, Value);

/// What a monitor would open is on the card "When this goes down" before it happens, with the
/// rules that will post about it. Whatever a rule checks, it answers for a [`ComingRecord`] as it
/// does for the record once that is there: an incident, an alert, a monitor with its status
/// changed.
#[tokio::test]
async fn a_rule_says_beforehand_whether_it_will_post() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let ada = world.person("Ada", "ada@acme.test", None).await?;
    let incident = world.incident("Checkout is down").await?;
    let (project, incident_id) = (world.project, &incident.id);
    let [team, shop, urgent, offline, monitor, open, slow, alert, other] =
        std::array::from_fn(|_| Uuid::new_v4());
    for sql in [
        format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team}', 1, '{project}', 'Shop', 'shop')"#
        ),
        format!(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ('{shop}', 1, '{project}', 'shop', 'shop', '#22c55e'),
                      ('{urgent}', 1, '{project}', 'urgent', 'urgent', '#ef4444')"#
        ),
        format!(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "priority")
               VALUES ('{offline}', 1, '{project}', 'Offline', 'offline', '#dc2626', 2)"#
        ),
        format!(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug",
                   "monitorType", "currentMonitorStatusId")
               VALUES ('{monitor}', 1, '{project}', 'Checkout', 'checkout', 'Website', '{offline}')"#
        ),
        format!(
            r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ('{monitor}', '{shop}')"#
        ),
        format!(
            r#"INSERT INTO "MonitorOwnerUser" ("version", "projectId", "monitorId", "userId")
               VALUES (1, '{project}', '{monitor}', '{ada}')"#
        ),
        format!(
            r#"UPDATE "Incident" SET "description" = 'Cards are refused.'
               WHERE "_id" = '{incident_id}'"#
        ),
        format!(
            r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
               VALUES ('{incident_id}', '{monitor}')"#
        ),
        format!(
            r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId")
               VALUES ('{incident_id}', '{urgent}')"#
        ),
        format!(
            r#"INSERT INTO "IncidentOwnerTeam" ("version", "projectId", "incidentId", "teamId")
               VALUES (1, '{project}', '{incident_id}', '{team}')"#
        ),
        format!(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState")
               VALUES ('{open}', 1, '{project}', 'Open', '#dc2626', 1, TRUE)"#
        ),
        format!(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color",
                   "order")
               VALUES ('{slow}', 1, '{project}', 'Slow', 'slow', '#f59e0b', 1)"#
        ),
        format!(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "description",
                   "alertNumber", "currentAlertStateId", "alertSeverityId", "monitorId")
               VALUES ('{alert}', 1, '{project}', 'Checkout is slow', 'It answers late.', 7,
                   '{open}', '{slow}', '{monitor}')"#
        ),
        format!(
            r#"INSERT INTO "AlertLabel" ("alertId", "labelId") VALUES ('{alert}', '{urgent}')"#
        ),
        format!(
            r#"INSERT INTO "AlertOwnerUser" ("version", "projectId", "alertId", "userId")
               VALUES (1, '{project}', '{alert}', '{ada}')"#
        ),
    ] {
        world.execute(sql).await?;
    }
    let text = |id: Uuid| Some(id.to_string());
    let numbered = |number| WorkspaceChannelNameSource::Numbered {
        number,
        number_with_prefix: None,
    };
    let about = |event_type, id: Uuid| {
        WorkspaceRecord::new(project.to_string(), event_type, id.to_string())
    };
    let of_monitor = ComingRecord {
        monitor_id: monitor.to_string(),
        monitor_label_ids: vec![shop.to_string()],
        label_ids: vec![urgent.to_string()],
        ..ComingRecord::default()
    };
    let monitors: [Condition; 2] = [
        ("Monitors", "Contains Any", json!([monitor]), json!([other])),
        (
            "Monitor Labels",
            "Contains Any",
            json!([shop]),
            json!([urgent]),
        ),
    ];
    let (created, later) = (world.states[0].1, world.states[1].1);
    let cases: [(
        WorkspaceRecord,
        WorkspaceChannelNameSource,
        ComingRecord,
        Vec<Condition>,
    ); 3] = [
        (
            incident.clone(),
            numbered(42),
            ComingRecord {
                title: "Checkout is down".to_string(),
                description: "Cards are refused.".to_string(),
                state_id: text(created),
                severity_id: text(world.severity),
                owner_ids: vec![team.to_string()],
                ..of_monitor.clone()
            },
            vec![
                ("Incident Title", "Contains", json!("down"), json!("slow")),
                (
                    "Incident Description",
                    "Contains",
                    json!("refused"),
                    json!("late"),
                ),
                (
                    "Incident State",
                    "Contains Any",
                    json!([created]),
                    json!([later]),
                ),
                (
                    "Incident Severity",
                    "Contains Any",
                    json!([world.severity]),
                    json!([slow]),
                ),
                (
                    "Incident Labels",
                    "Contains Any",
                    json!([urgent]),
                    json!([shop]),
                ),
                (
                    "Incident Owner",
                    "Contains Any",
                    json!([other, team]),
                    json!([ada]),
                ),
                monitors[0].clone(),
                monitors[1].clone(),
            ],
        ),
        (
            about(WorkspaceEventType::Alert, alert),
            numbered(7),
            ComingRecord {
                title: "Checkout is slow".to_string(),
                description: "It answers late.".to_string(),
                state_id: text(open),
                severity_id: text(slow),
                owner_ids: vec![ada.to_string()],
                ..of_monitor
            },
            vec![
                ("Alert Title", "Contains", json!("slow"), json!("down")),
                (
                    "Alert Description",
                    "Contains",
                    json!("late"),
                    json!("refused"),
                ),
                (
                    "Alert State",
                    "Contains Any",
                    json!([open]),
                    json!([created]),
                ),
                (
                    "Alert Severity",
                    "Contains Any",
                    json!([slow]),
                    json!([world.severity]),
                ),
                (
                    "Alert Labels",
                    "Contains Any",
                    json!([urgent]),
                    json!([shop]),
                ),
                ("Alert Owner", "Contains Any", json!([ada]), json!([team])),
                monitors[0].clone(),
                monitors[1].clone(),
            ],
        ),
        (
            about(WorkspaceEventType::Monitor, monitor),
            WorkspaceChannelNameSource::Named {
                name: "Checkout".to_string(),
            },
            ComingRecord {
                title: "Checkout".to_string(),
                label_ids: vec![shop.to_string()],
                monitor_id: monitor.to_string(),
                monitor_type: Some("Website".to_string()),
                monitor_status_id: text(offline),
                owner_ids: vec![ada.to_string()],
                ..ComingRecord::default()
            },
            vec![
                (
                    "Monitor Name",
                    "Starts With",
                    json!("Check"),
                    json!("Search"),
                ),
                (
                    "Monitor Type",
                    "Contains Any",
                    json!(["Website"]),
                    json!(["Ping"]),
                ),
                (
                    "Monitor Status",
                    "Contains Any",
                    json!([offline]),
                    json!([other]),
                ),
                ("Monitor Owner", "Contains Any", json!([ada]), json!([team])),
                monitors[0].clone(),
                monitors[1].clone(),
            ],
        ),
    ];
    for (record, name, coming, conditions) in cases {
        rules_say_beforehand(&world, &record, &name, coming, &conditions).await?;
    }
    Ok(())
}

/// The episode an incident or alert opens is on that card too (#19183): the rules for episodes
/// answer for it beforehand as well.
#[tokio::test]
async fn a_rule_says_beforehand_whether_it_will_post_an_episode() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let ada = world.person("Ada", "ada@acme.test", None).await?;
    let (project, critical, created) = (world.project, world.severity, world.states[0].1);
    let [team, urgent, open, slow, outage, slowness, other] =
        std::array::from_fn(|_| Uuid::new_v4());
    for sql in [
        format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team}', 1, '{project}', 'Shop', 'shop')"#
        ),
        format!(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ('{urgent}', 1, '{project}', 'urgent', 'urgent', '#ef4444')"#
        ),
        format!(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState")
               VALUES ('{open}', 1, '{project}', 'Open', '#dc2626', 1, TRUE)"#
        ),
        format!(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color",
                   "order")
               VALUES ('{slow}', 1, '{project}', 'Slow', 'slow', '#f59e0b', 1)"#
        ),
        format!(
            r#"INSERT INTO "IncidentEpisode" ("_id", "version", "projectId", "title",
                   "description", "episodeNumber", "currentIncidentStateId", "incidentSeverityId")
               VALUES ('{outage}', 1, '{project}', 'Checkout is down', 'Cards are refused.', 3,
                   '{created}', '{critical}')"#
        ),
        format!(
            r#"INSERT INTO "AlertEpisode" ("_id", "version", "projectId", "title",
                   "description", "episodeNumber", "currentAlertStateId", "alertSeverityId")
               VALUES ('{slowness}', 1, '{project}', 'Checkout is slow', 'It answers late.', 4,
                   '{open}', '{slow}')"#
        ),
        format!(
            r#"INSERT INTO "IncidentEpisodeLabel" ("incidentEpisodeId", "labelId")
               VALUES ('{outage}', '{urgent}')"#
        ),
        format!(
            r#"INSERT INTO "AlertEpisodeLabel" ("alertEpisodeId", "labelId")
               VALUES ('{slowness}', '{urgent}')"#
        ),
        format!(
            r#"INSERT INTO "IncidentEpisodeOwnerTeam" ("version", "projectId",
                   "incidentEpisodeId", "teamId")
               VALUES (1, '{project}', '{outage}', '{team}')"#
        ),
        format!(
            r#"INSERT INTO "AlertEpisodeOwnerUser" ("version", "projectId", "alertEpisodeId",
                   "userId")
               VALUES (1, '{project}', '{slowness}', '{ada}')"#
        ),
    ] {
        world.execute(sql).await?;
    }
    for (event_type, id, number, title, description, names, ids) in [
        (
            WorkspaceEventType::IncidentEpisode,
            outage,
            3,
            "Checkout is down",
            "Cards are refused.",
            [
                "Incident Episode Title",
                "Incident Episode Description",
                "Incident Episode State",
                "Incident Episode Severity",
                "Incident Episode Labels",
                "Incident Episode Owner",
            ],
            [created, critical, urgent, team],
        ),
        (
            WorkspaceEventType::AlertEpisode,
            slowness,
            4,
            "Checkout is slow",
            "It answers late.",
            [
                "Alert Episode Title",
                "Alert Episode Description",
                "Alert Episode State",
                "Alert Episode Severity",
                "Alert Episode Labels",
                "Alert Episode Owner",
            ],
            [open, slow, urgent, ada],
        ),
    ] {
        let mut conditions: Vec<Condition> = vec![
            (names[0], "Contains", json!(title), json!("Search")),
            (names[1], "Contains", json!(description), json!("Log in")),
        ];
        conditions.extend(names[2..].iter().zip(ids).map(|(name, id)| {
            let (holds, fails) = (json!([other, id]), json!([other]));
            (*name, "Contains Any", holds, fails)
        }));
        let [state, severity, label, owner] = ids.map(|id| id.to_string());
        let coming = ComingRecord {
            title: title.to_string(),
            description: description.to_string(),
            state_id: Some(state),
            severity_id: Some(severity),
            label_ids: vec![label],
            owner_ids: vec![owner],
            ..ComingRecord::default()
        };
        let record = WorkspaceRecord::new(project.to_string(), event_type, id.to_string());
        let name = WorkspaceChannelNameSource::Numbered {
            number,
            number_with_prefix: None,
        };
        rules_say_beforehand(&world, &record, &name, coming, &conditions).await?;
    }
    Ok(())
}

/// Asserts that a rule of each condition says of `coming` what it does of `record`, which is there
/// already.
async fn rules_say_beforehand(
    world: &World,
    record: &WorkspaceRecord,
    name: &WorkspaceChannelNameSource,
    coming: ComingRecord,
    conditions: &[Condition],
) -> TestResult {
    let will_post = coming.rule_matcher(record.event_type);
    let rule = |how: &Value, check_on: &str, condition: &str, value: &Value| {
        json!({
            "shouldCreateNewChannel": true, "filterCondition": how,
            "filters": [{ "checkOn": check_on, "conditionType": condition, "value": value }],
        })
    };
    let mut asked = Vec::new();
    for (check_on, condition, holds, fails) in conditions {
        asked.push((rule(&json!("All"), check_on, condition, holds), true));
        asked.push((rule(&json!("Any"), check_on, condition, fails), false));
    }
    // No form makes these: a rule that says neither "All" nor "Any" posts nothing, and a condition
    // that does not say how it compares is none.
    let (check_on, condition, holds, _) = &conditions[0];
    asked.push((rule(&Value::Null, check_on, condition, holds), false));
    asked.push((rule(&json!("All"), check_on, "", holds), true));
    let mut rules = Vec::new();
    for (rule, is_matched) in asked {
        assert_eq!(will_post(&rule), is_matched, "{rule}");
        let id = world
            .rule_about(record.event_type.as_str(), "Slack", rule.clone())
            .await?;
        rules.push((id.to_string(), rule, is_matched));
    }
    // Every rule that matches opens the one channel, which names them all.
    let opened = world.engine.open_record_channels(record, name, false).await;
    assert_eq!(opened.channels.len(), 1);
    let posting = &opened.channels[0].notification_rule_ids;
    for (id, rule, is_matched) in rules {
        assert_eq!(posting.contains(&id), is_matched, "{rule}");
    }
    Ok(())
}

#[tokio::test]
async fn later_channel_open_burst_opens_all_without_blocking_other_projects() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({
                "shouldCreateNewChannel": true,
                "newChannelTemplateName": "sev-",
                "filterCondition": "All",
                "filters": []
            }),
        )
        .await?;

    // Set up a second project (Project B) on Mattermost with its own create-channel rule.
    let project_b = Uuid::new_v4();
    let state_b = Uuid::new_v4();
    let sev_b = Uuid::new_v4();
    world
        .execute(format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ('{project_b}', 1, 'Globex', 'globex')"#
        ))
        .await?;
    world
        .execute(format!(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                   "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ('{state_b}', 1, '{project_b}', 'Identified', '{state_b}', '#ff0000', 0,
                       TRUE, FALSE, FALSE)"#
        ))
        .await?;
    world
        .execute(format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ('{sev_b}', 1, '{project_b}', 'Critical', 'critical', '#ff0000', 1)"#
        ))
        .await?;
    world
        .create(
            "WorkspaceProjectAuthToken",
            json!({
                "projectId": project_b,
                "workspaceType": "Mattermost",
                "authToken": json!({
                    "serverUrl": world.base,
                    "accessToken": "mm-b",
                    "teamId": MM_TEAM,
                }).to_string(),
                "workspaceProjectId": "mm-b",
                "miscData": {},
            }),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
               "eventType", "workspaceType", "notificationRule")
           VALUES ($1, 1, $2, 'Project B Critical', 'Incident', 'Mattermost', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_b)
    .bind(json!({
        "shouldCreateNewChannel": true,
        "newChannelTemplateName": "p2sev",
        "filterCondition": "All",
        "filters": []
    }))
    .execute(&world.pool)
    .await?;

    // Create 20 incidents in Project A already initialized with empty channel list (so later rules open channels).
    let mut incidents_a = Vec::with_capacity(20);
    for n in 1..=20i32 {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId",
                   "incidentSeverityId", "postUpdatesToWorkspaceChannels", "declaredAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, '[]'::jsonb, NOW())"#,
        )
        .bind(id)
        .bind(world.project)
        .bind(format!("Burst {n}"))
        .bind(id.to_string())
        .bind(n)
        .bind(format!("INC-{n}"))
        .bind(world.states[0].1)
        .bind(world.severity)
        .execute(&world.pool)
        .await?;
        incidents_a.push(WorkspaceRecord::new(
            world.project.to_string(),
            WorkspaceEventType::Incident,
            id.to_string(),
        ));
    }
    let inc_b_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId",
               "incidentSeverityId", "postUpdatesToWorkspaceChannels", "declaredAt")
           VALUES ($1, 1, $2, 'Project B Critical', $3, 10, 'INC-10', $4, $5, '[]'::jsonb, NOW())"#,
    )
    .bind(inc_b_id)
    .bind(project_b)
    .bind(inc_b_id.to_string())
    .bind(state_b)
    .bind(sev_b)
    .execute(&world.pool)
    .await?;
    let inc_b = WorkspaceRecord::new(
        project_b.to_string(),
        WorkspaceEventType::Incident,
        inc_b_id.to_string(),
    );

    // Slow down Slack channel creation (250ms each). With the old global LOCKS_AT_ONCE = 2,
    // 20 incidents would serialize 2 at a time (~2.5s+) and block Project B behind them (#21687).
    world.workspaces.lock().slack_create_delay = Duration::from_millis(250);
    let burst_start = std::time::Instant::now();
    let mut set = tokio::task::JoinSet::new();
    for record in incidents_a {
        let engine = world.engine.clone();
        set.spawn(async move {
            let opened = engine.open_channels_for_rules_that_now_match(&record).await;
            opened.len()
        });
    }
    // Give Project A a brief moment to occupy its per-project slots, then open Project B's channel.
    tokio::time::sleep(Duration::from_millis(30)).await;
    let b_start = std::time::Instant::now();
    let opened_b = world
        .engine
        .open_channels_for_rules_that_now_match(&inc_b)
        .await;
    let b_elapsed = b_start.elapsed();
    assert_eq!(opened_b.len(), 1, "Project B channel must open");
    // Its own channel takes 250 ms. Behind those of Project A it would be 2.5 s and more.
    assert!(
        b_elapsed < Duration::from_millis(1_500),
        "Project B must not wait behind Project A's slow Slack opens, took {b_elapsed:?}"
    );

    let mut total_a = 0usize;
    while let Some(res) = set.join_next().await {
        total_a += res?;
    }
    assert_eq!(total_a, 20, "all 20 Project A channels must open");
    assert!(
        burst_start.elapsed() < Duration::from_secs(4),
        "per-project concurrency should open 20 channels in parallel batches, took {:?}",
        burst_start.elapsed()
    );
    Ok(())
}

#[tokio::test]
async fn later_channel_open_lock_timeout_logs_and_queues_retry_until_opened() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({
                "shouldCreateNewChannel": true,
                "newChannelTemplateName": "sev-",
                "filterCondition": "All",
                "filters": []
            }),
        )
        .await?;
    let incident = world.incident("Lock timeout retry").await?;
    sqlx::query(
        r#"UPDATE "Incident" SET "postUpdatesToWorkspaceChannels" = '[]'::jsonb WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&incident.id)?)
    .execute(&world.pool)
    .await?;

    // Hold the record's distributed channel lock from another worker so the first attempt times out.
    let lease_key = ou_notifications::record_channel_lease_name(&incident.id);
    let competing = ou_jobs::lock::SharedLock::try_hold(&world.pool, &lease_key)
        .await?
        .ok_or("expected competing lock")?;

    let first = ou_notifications::with_record_channel_lock_wait(
        Duration::from_millis(120),
        world
            .engine
            .open_channels_for_rules_that_now_match(&incident),
    )
    .await;
    assert!(first.is_empty());

    // Notification Log must record the deferral (not silently drop it) (#21687).
    let log_messages: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT "actionType", "status", "statusMessage"
           FROM "WorkspaceNotificationLog"
           WHERE "projectId" = $1 AND "incidentId" = $2
           ORDER BY "createdAt""#,
    )
    .bind(world.project)
    .bind(Uuid::parse_str(&incident.id)?)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(log_messages.len(), 1, "{log_messages:?}");
    assert_eq!(log_messages[0].0, "CreateChannel");
    assert_eq!(log_messages[0].1, "Error");
    assert!(
        log_messages[0].2.contains("queued to retry"),
        "{log_messages:?}"
    );

    // Wait briefly for the async owed-job enqueue task to insert the OpenChannels retry job.
    let mut owed_line: Option<String> = None;
    for _ in 0..40 {
        owed_line = sqlx::query_scalar(
            r#"SELECT "idempotency_key"
               FROM "ou_jobs"
               WHERE "queue" = $1
                 AND "payload"->'held'->0 ? 'openChannels'
               LIMIT 1"#,
        )
        .bind(RECORD_FOLLOW_UP_QUEUE)
        .fetch_optional(&world.pool)
        .await?;
        if owed_line.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let line = owed_line.ok_or("expected owed OpenChannels job on RecordCreatedFollowUp")?;

    // Release the competing lock and run the queued retry: channel must open cleanly
    // (the deferral log row must NOT trigger was_channel_refused!).
    competing.release().await;
    world
        .engine
        .post_waiting(WaitingPosts::Owed(&line), false)
        .await?;

    let channels: Value = sqlx::query_scalar(
        r#"SELECT "postUpdatesToWorkspaceChannels" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&incident.id)?)
    .fetch_one(&world.pool)
    .await?;
    let list = channels.as_array().ok_or("expected channel array")?;
    assert_eq!(list.len(), 1, "retry must open the channel: {channels}");
    Ok(())
}

/// Regression test: `post_message_soon` finishes when `finish_queued_posts` resolves, and
/// `archive_record_channels` waits for earlier queued posts in strict FIFO order and completes
/// archiving before returning (preventing races such as monitor deletion reading a deleted row).
#[tokio::test]
async fn archive_waits_behind_post_message_soon_in_fifo_order_and_completes_before_returning(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({
                "shouldCreateNewChannel": true,
                "archiveChannelAutomatically": true,
            }),
        )
        .await?;
    let incident = world.incident("Checkout is down").await?;
    let opened = world.open(&incident).await;
    let channel = opened
        .first()
        .map(|(id, _)| id.clone())
        .ok_or("no channel opened")?;
    world.forget_calls();

    world.workspaces.lock().slack_post_delay = Duration::from_millis(60);

    // 1. `finish_queued_posts` waits until a queued `post_message_soon` has been delivered.
    let first = WorkspaceMessage::new(incident.clone(), "First async update");
    world.engine.post_message_soon(&first).await;
    world.engine.finish_queued_posts().await;
    let first_posts = world.sent("/api/chat.postMessage");
    assert_eq!(first_posts.len(), 1, "{first_posts:?}");
    assert!(
        words(&first_posts[0]).contains("First async update"),
        "{first_posts:?}"
    );

    // 2. `archive_record_channels` waits behind a queued `post_message_soon`, preserves FIFO order
    //    (queued post -> archive farewell -> conversations.archive), and finishes before returning.
    world.forget_calls();
    let second = WorkspaceMessage::new(incident.clone(), "Resolved state update");
    world.engine.post_message_soon(&second).await;
    world
        .engine
        .archive_record_channels(&incident, "Archiving now.")
        .await;

    let observed: Vec<(String, String)> = world
        .workspaces
        .lock()
        .calls
        .iter()
        .filter(|call| {
            call.path == "/api/chat.postMessage" || call.path == "/api/conversations.archive"
        })
        .map(|call| (call.path.clone(), words(&call.body)))
        .collect();
    assert_eq!(observed.len(), 3, "{observed:?}");
    assert_eq!(observed[0].0, "/api/chat.postMessage");
    assert!(
        observed[0].1.contains("Resolved state update"),
        "{observed:?}"
    );
    assert_eq!(observed[1].0, "/api/chat.postMessage");
    assert!(observed[1].1.contains("Archiving now."), "{observed:?}");
    assert_eq!(observed[2].0, "/api/conversations.archive");

    let archived: Vec<Value> = world
        .sent("/api/conversations.archive")
        .into_iter()
        .map(|body| body["channel"].clone())
        .collect();
    assert_eq!(archived, [channel.as_str()]);
    Ok(())
}

mod descriptions;
mod unread;
