//! A Slack, Microsoft Teams or Mattermost connection, or a rule's channel, that stops taking the
//! posts OneUptime makes as the project's bot is marked Not working, its project's owners and
//! admins are owed an email about it once, and a post that goes out again clears it (Node's
//! `WorkspaceBrokenState.recordPosts`, #12939; Mattermost's, #13055) - on a fresh copy of the
//! schema (`OU_TEST_PG_URL`; skipped without it), against one local fake that answers as the
//! three of them do and refuses what a test tells it to.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessaging,
    WorkspaceRecord, WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::project_notices::{
    BrokenConnectionNotice, BROKEN_CONNECTION_NOTICE_JOB_NAME,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_broken_state::{owners_and_admins, PayloadRule};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The organization the project is connected to.
pub(crate) const TENANT: &str = "11111111-2222-4333-8444-555555555555";
/// The organization the server's app is registered in, which is not the project's.
const APP_TENANT: &str = "99999999-2222-4333-8444-555555555555";
pub(crate) const TEAM: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
/// The token Entra ID gives for Microsoft Graph.
pub(crate) const NEW_GRAPH_TOKEN: &str = "new.graph.token";
const MM_TEAM: &str = "mmteamaaaaaaaaaaaaaaaaaaaa";
const DASHBOARD: &str = "https://ou.test/dashboard";

// ---------------------------------------------------------------- the fake

/// What the fake answers, and the refusals it was told to give: the first whose words are all
/// in a request - `METHOD path`, its bearer token, its body - is its answer.
#[derive(Debug, Default)]
pub(crate) struct Workspaces {
    refusals: Vec<(Vec<String>, u16, Value)>,
    /// How many more requests to a path are asked to come back a second later.
    pub(crate) too_many: HashMap<&'static str, usize>,
    /// Override `Retry-After` seconds on 429 responses (defaults to `1`).
    pub(crate) retry_after_secs: Option<u64>,
    /// Optional delay before answering `/api/conversations.list` (for coalescing tests).
    pub(crate) list_delay: Duration,
    /// The channels Slack lists, by their ids and names.
    pub(crate) slack_channels: Vec<(String, String)>,
    /// The Slack channels that were deleted, by their ids.
    pub(crate) deleted: Vec<String>,
    /// What was asked, as `refusals` reads it.
    pub(crate) asked: Vec<String>,
}

type Shared = Arc<Mutex<Workspaces>>;

pub(crate) fn refuse(shared: &Shared, words: &[&str], status: u16, answer: Value) {
    shared.lock().refusals.push((
        words.iter().map(ToString::to_string).collect(),
        status,
        answer,
    ));
}

pub(crate) fn stop_refusing(shared: &Shared) {
    shared.lock().refusals.clear();
}

async fn answer(
    State(shared): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8_lossy()
        .to_string();
    let body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(key, value)| (key.to_string(), json!(value)))
                .collect(),
        )
    });
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let request = format!("{method} {path} {token} {body}");
    shared.lock().asked.push(request.clone());
    let too_many = shared
        .lock()
        .too_many
        .get_mut(path.as_str())
        .filter(|times| **times > 0)
        .map(|times| *times -= 1);
    if too_many.is_some() {
        let retry_after = shared.lock().retry_after_secs.unwrap_or(1).to_string();
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", retry_after)],
            Json(json!({ "ok": false, "error": "ratelimited" })),
        )
            .into_response();
    }
    if let Some((_, status, refusal)) = shared
        .lock()
        .refusals
        .iter()
        .find(|(words, ..)| words.iter().all(|word| request.contains(word.as_str())))
    {
        let status = StatusCode::from_u16(*status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        return (status, Json(refusal.clone())).into_response();
    }
    let ok = |answer: Value| Json(answer).into_response();
    let is_deleted = |id: &Value| {
        shared
            .lock()
            .deleted
            .iter()
            .any(|gone| *id == gone.as_str())
    };
    match (method.as_str(), path.as_str()) {
        ("POST", "/api/conversations.list") => {
            let delay = shared.lock().list_delay;
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let number = |key: &str| body[key].as_str().and_then(|n| n.parse::<usize>().ok());
            let from = number("cursor").unwrap_or_default();
            let to = from + number("limit").unwrap_or(100);
            let channels = shared.lock().slack_channels.clone();
            let page: Vec<Value> = channels
                .iter()
                .take(to)
                .skip(from)
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect();
            let next = if to < channels.len() {
                to.to_string()
            } else {
                String::new()
            };
            ok(json!({
                "ok": true, "channels": page, "response_metadata": { "next_cursor": next },
            }))
        }
        ("POST", "/api/conversations.members" | "/api/chat.postMessage")
            if is_deleted(&body["channel"]) =>
        {
            ok(json!({ "ok": false, "error": "channel_not_found" }))
        }
        ("POST", "/api/conversations.members") => ok(json!({ "ok": true, "members": ["U_BOT"] })),
        ("POST", "/api/chat.postMessage") => {
            ok(json!({ "ok": true, "channel": body["channel"], "ts": "1.1" }))
        }
        ("POST", slack) if slack.starts_with("/api/") && !slack.starts_with("/api/v4/") => {
            ok(json!({ "ok": true }))
        }
        ("POST", token) if token.ends_with("/oauth2/v2.0/token") => {
            let is_for_graph = body["scope"] == "https://graph.microsoft.com/.default";
            let token = if is_for_graph {
                NEW_GRAPH_TOKEN
            } else {
                "fresh"
            };
            ok(json!({ "access_token": token, "expires_in": 3599 }))
        }
        ("GET", channels) if channels == format!("/v1.0/teams/{TEAM}/channels") => {
            ok(json!({ "value": [
                { "id": "19:ops@thread.tacv2", "displayName": "Ops", "membershipType": "standard" },
            ] }))
        }
        ("POST", activity) if activity.starts_with("/v3/conversations/") => {
            ok(json!({ "id": "activity-1" }))
        }
        ("GET", channel) if channel.starts_with("/api/v4/teams/") => {
            let name = channel.rsplit('/').next().unwrap_or_default();
            ok(json!({
                "id": mattermost_id(name), "name": name, "type": "O", "team_id": MM_TEAM,
            }))
        }
        ("POST", "/api/v4/posts") => ok(json!({ "id": "mmpostaaaaaaaaaaaaaaaaaaaa" })),
        _ => ok(json!({})),
    }
}

/// A Mattermost channel's id, made of its name: `oldroom` and `a`s to 26 characters.
fn mattermost_id(name: &str) -> String {
    let letters: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    format!("{letters:a<26}")
}

// ----------------------------------------------------- what people are owed

/// An email that somebody is owed.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct OwedEmail {
    pub(crate) to: String,
    pub(crate) subject: String,
    pub(crate) html: String,
}

/// The emails that people are owed about connections that take no more posts, each as the
/// workers' job makes it now and to whom it sends it.
pub(crate) async fn owed_emails(service: &PgService, pool: &PgPool) -> TestResult<Vec<OwedEmail>> {
    let job = BROKEN_CONNECTION_NOTICE_JOB_NAME;
    let mut emails = Vec::new();
    for owed in ou_db_pg::testing::owed_notices(pool, job).await? {
        let notice: BrokenConnectionNotice = serde_json::from_value(owed)?;
        let Some(email) = notice.email(pool, Some(DASHBOARD)).await? else {
            continue;
        };
        for person in owners_and_admins(service, email.project_id).await? {
            emails.push(OwedEmail {
                to: person.email.unwrap_or_default(),
                subject: email.subject.clone(),
                html: email.html.as_str().to_owned(),
            });
        }
    }
    emails.sort();
    Ok(emails)
}

/// The emails, as "to: subject".
pub(crate) fn to_and_subject(emails: &[OwedEmail]) -> Vec<String> {
    emails
        .iter()
        .map(|email| format!("{}: {}", email.to, email.subject))
        .collect()
}

// ------------------------------------------------------------- the projects

pub(crate) struct World {
    _database: ou_testkit::TestPgDatabase,
    pub(crate) pool: PgPool,
    pub(crate) service: Arc<PgService>,
    pub(crate) workspaces: Shared,
    base: String,
}

/// A project's state of a connection or a rule: `brokenSince` is set, and `brokenReason`.
#[derive(Debug, PartialEq, Eq)]
struct Mark {
    is_broken: bool,
    reason: Option<String>,
}

const WORKING: Mark = Mark {
    is_broken: false,
    reason: None,
};

fn broken(reason: &str) -> Mark {
    Mark {
        is_broken: true,
        reason: Some(reason.to_string()),
    }
}

impl World {
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        // Where a record's messages wait for its Created card.
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let workspaces = Shared::default();
        workspaces.lock().slack_channels = vec![
            ("C_OPS".to_string(), "ops".to_string()),
            ("C_EXEC".to_string(), "exec".to_string()),
        ];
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
                encryption_secret: "broken-posts-secret".to_string(),
                ..PgServiceConfig::default()
            },
        ));
        Ok(Some(Self {
            _database: database,
            pool,
            service,
            workspaces,
            base,
        }))
    }

    fn teams_client(&self) -> MicrosoftTeamsClient {
        let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
        teams.sign_in_origin_override = Some(self.base.clone());
        teams.graph_origin_override = Some(self.base.clone());
        teams
    }

    pub(crate) fn teams_app() -> TeamsAppCredentials {
        TeamsAppCredentials::from_settings(|name| {
            Some(
                match name {
                    "MICROSOFT_TEAMS_APP_CLIENT_ID" => "app-id",
                    "MICROSOFT_TEAMS_APP_CLIENT_SECRET" => "app-secret",
                    _ => APP_TENANT,
                }
                .to_string(),
            )
        })
    }

    fn ssrf_policy() -> SsrfPolicy {
        SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
            ..SsrfPolicy::default()
        }
    }

    /// What posts as projects' bots, through the fake.
    pub(crate) fn posts(&self) -> WorkspaceBotPosts {
        WorkspaceBotPosts::new(self.pool.clone(), Arc::clone(&self.service))
            .with_slack_client(SlackClient::new(format!("{}/api", self.base), false))
            .with_teams_client(self.teams_client())
            .with_teams_app(Self::teams_app())
            .with_ssrf_policy(Self::ssrf_policy())
    }

    /// What posts about records in their rules' channels, through the fake.
    pub(crate) fn engine(&self) -> LiveWorkspaceMessaging {
        LiveWorkspaceMessaging::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            "https://ou.test",
        )
        .with_slack_client(SlackClient::new(format!("{}/api", self.base), false))
        .with_teams_client(self.teams_client())
        .with_teams_app(Self::teams_app())
        .with_ssrf_policy(Self::ssrf_policy())
    }

    /// A project, its owner, an admin, and a member who holds neither.
    pub(crate) async fn project(&self, name: &str) -> TestResult<Uuid> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
        )
        .bind(project)
        .bind(name)
        .bind(project.to_string())
        .execute(&self.pool)
        .await?;
        let slug = name.to_lowercase();
        self.person(project, &format!("owner@{slug}.test"), Some("ProjectOwner"))
            .await?;
        self.person(project, &format!("admin@{slug}.test"), Some("ProjectAdmin"))
            .await?;
        self.person(project, &format!("member@{slug}.test"), None)
            .await?;
        Ok(project)
    }

    /// Somebody of the project, in a team of their own that holds `permission`.
    async fn person(&self, project: Uuid, email: &str, permission: Option<&str>) -> TestResult {
        let (user, team) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, $2, $2, $3)"#,
        )
        .bind(user)
        .bind(email)
        .bind(user.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(team)
        .bind(project)
        .bind(email)
        .bind(team.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(user)
        .execute(&self.pool)
        .await?;
        if let Some(permission) = permission {
            sqlx::query(
                r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId",
                       "permission", "isBlockPermission", "scope")
                   VALUES ($1, 1, $2, $3, $4, FALSE, 'All')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(team)
            .bind(permission)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Connects the project to a workspace, with `token` as its bot's: its connection's id.
    pub(crate) async fn connect(
        &self,
        project: Uuid,
        workspace: &str,
        token: &str,
    ) -> TestResult<Uuid> {
        let (token, workspace_project_id, misc_data) = match workspace {
            "Slack" => (token.to_string(), "T_ACME", json!({ "botUserId": "U_BOT" })),
            "MicrosoftTeams" => (
                token.to_string(),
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
            _ => (
                json!({ "serverUrl": self.base, "accessToken": token, "teamId": MM_TEAM })
                    .to_string(),
                "mm",
                json!({}),
            ),
        };
        let table = find_table("WorkspaceProjectAuthToken").ok_or("no such table")?;
        let row: Map<String, Value> = json!({
            "projectId": project, "workspaceType": workspace, "authToken": token,
            "workspaceProjectId": workspace_project_id, "miscData": misc_data,
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        self.service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        let id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "WorkspaceProjectAuthToken"
               WHERE "projectId" = $1 AND "workspaceType" = $2"#,
        )
        .bind(project)
        .bind(workspace)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// A rule of the project for incidents, posting in the existing channels it names.
    pub(crate) async fn rule(
        &self,
        project: Uuid,
        workspace: &str,
        channels: &str,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
                   "eventType", "workspaceType", "notificationRule")
               VALUES ($1, 1, $2, $3, 'Incident', $4, $5)"#,
        )
        .bind(id)
        .bind(project)
        .bind(channels)
        .bind(workspace)
        .bind(json!({ "shouldPostToExistingChannel": true, "existingChannelNames": channels }))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    pub(crate) async fn incident(&self, project: Uuid) -> TestResult<WorkspaceRecord> {
        let (id, state, severity) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
                   "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, 'Identified', $3, '#ff0000', 1, TRUE, FALSE, FALSE)"#,
        )
        .bind(state)
        .bind(project)
        .bind(state.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
        )
        .bind(severity)
        .bind(project)
        .bind(severity.to_string())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
                   "incidentNumber", "incidentNumberWithPrefix", "currentIncidentStateId",
                   "incidentSeverityId", "declaredAt")
               VALUES ($1, 1, $2, 'Checkout is down', $3, 42, 'INC-42', $4, $5, NOW())"#,
        )
        .bind(id)
        .bind(project)
        .bind(id.to_string())
        .bind(state)
        .bind(severity)
        .execute(&self.pool)
        .await?;
        Ok(WorkspaceRecord::new(
            project.to_string(),
            WorkspaceEventType::Incident,
            id.to_string(),
        ))
    }

    async fn mark_of(&self, table: &str, id: Uuid) -> TestResult<Mark> {
        let sql =
            format!(r#"SELECT "brokenSince", "brokenReason" FROM "{table}" WHERE "_id" = $1"#);
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        Ok(Mark {
            is_broken: row
                .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("brokenSince")?
                .is_some(),
            reason: row.try_get("brokenReason")?,
        })
    }

    async fn connection(&self, id: Uuid) -> TestResult<Mark> {
        self.mark_of("WorkspaceProjectAuthToken", id).await
    }

    async fn rule_mark(&self, id: Uuid) -> TestResult<Mark> {
        self.mark_of("WorkspaceNotificationRule", id).await
    }

    /// The emails that people are owed, as "to: subject".
    async fn emails(&self) -> TestResult<Vec<String>> {
        let emails = owed_emails(&self.service, &self.pool).await?;
        Ok(to_and_subject(&emails))
    }
}

pub(crate) fn created(incident: &WorkspaceRecord) -> WorkspaceMessage {
    let mut message = WorkspaceMessage::new(incident.clone(), "Checkout is down");
    message.announces_record = true;
    message.update_kinds = Some(vec![WorkspaceUpdateKind::Created]);
    message.blocks = vec![WorkspaceMessageBlocks::CreatedCard];
    message
}

pub(crate) fn note(incident: &WorkspaceRecord) -> WorkspaceMessage {
    let mut message = WorkspaceMessage::new(incident.clone(), "📄 posted a note");
    message.update_kinds = Some(vec![WorkspaceUpdateKind::PrivateNotes]);
    message
}

const BLOCKS: [PostBlock; 0] = [];

// --------------------------------------------------------------- the tests

#[tokio::test]
async fn an_archived_slack_channel_marks_the_rule_posting_there_and_a_post_that_goes_out_clears_it(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    let connection = world.connect(project, "Slack", "xoxb-acme").await?;
    let ops = world.rule(project, "Slack", "ops").await?;
    let exec = world.rule(project, "Slack", "exec").await?;
    refuse(
        &world.workspaces,
        &["/api/chat.postMessage", "C_EXEC"],
        200,
        json!({ "ok": false, "error": "is_archived" }),
    );
    let engine = world.engine();
    let incident = world.incident(project).await?;
    engine.post_message(&created(&incident)).await;
    // The archived channel's rule is marked, with the channel and Slack's words; the rule whose
    // channel took the post, and the connection, are not.
    assert_eq!(world.rule_mark(exec).await?, broken("#exec: is_archived"));
    assert_eq!(world.rule_mark(ops).await?, WORKING);
    assert_eq!(world.connection(connection).await?, WORKING);
    // A channel's refusal is the rule's to put right: nobody is emailed.
    assert!(world.emails().await?.is_empty());

    // Unarchived, the next post that goes out there clears the mark.
    stop_refusing(&world.workspaces);
    engine.post_message(&note(&incident)).await;
    assert_eq!(world.rule_mark(exec).await?, WORKING);
    Ok(())
}

#[tokio::test]
async fn a_revoked_slack_token_marks_the_connection_once_and_tells_its_owners_and_admins_once(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let acme = world.project("Acme").await?;
    let globex = world.project("Globex").await?;
    let revoked = world.connect(acme, "Slack", "xoxb-acme").await?;
    let working = world.connect(globex, "Slack", "xoxb-globex").await?;
    let ops = world.rule(acme, "Slack", "ops").await?;
    refuse(
        &world.workspaces,
        &["xoxb-acme"],
        200,
        json!({ "ok": false, "error": "token_revoked" }),
    );
    let engine = world.engine();
    let incident = world.incident(acme).await?;
    engine.post_message(&created(&incident)).await;
    assert_eq!(world.connection(revoked).await?, broken("token_revoked"));
    // The connection refused for the rule: its channel said nothing.
    assert_eq!(world.rule_mark(ops).await?, WORKING);
    // The owner and the admin are told, once each; the member is not.
    assert_eq!(
        world.emails().await?,
        [
            "admin@acme.test: Slack stopped taking OneUptime's posts for Acme",
            "owner@acme.test: Slack stopped taking OneUptime's posts for Acme",
        ]
    );
    let owed = owed_emails(&world.service, &world.pool).await?;
    let html = &owed.first().ok_or("nobody is owed an email")?.html;
    assert!(html.contains("Slack said: token_revoked"), "{html}");
    assert!(
        html.contains(&format!("{DASHBOARD}/{acme}/settings/slack-integration")),
        "{html}"
    );

    // Refused again: still marked since the first time, and nobody is told twice.
    let since: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        r#"SELECT "brokenSince" FROM "WorkspaceProjectAuthToken" WHERE "_id" = $1"#,
    )
    .bind(revoked)
    .fetch_one(&world.pool)
    .await?;
    engine.post_message(&note(&incident)).await;
    let again: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        r#"SELECT "brokenSince" FROM "WorkspaceProjectAuthToken" WHERE "_id" = $1"#,
    )
    .bind(revoked)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(again, since);
    assert_eq!(world.emails().await?.len(), 2);

    // Another project's connection, which takes its posts, is not marked.
    let channel = ["ops".to_string()];
    let posted = world
        .posts()
        .post(
            globex,
            &BotPost {
                channel_names: &channel,
                ..BotPost::new(WorkspaceType::Slack, &BLOCKS)
            },
        )
        .await;
    assert_eq!(posted.threads.len(), 1, "{posted:?}");
    assert_eq!(world.connection(working).await?, WORKING);

    // Its token working again, the next post that goes out clears the mark.
    stop_refusing(&world.workspaces);
    engine.post_message(&note(&incident)).await;
    assert_eq!(world.connection(revoked).await?, WORKING);
    // Whoever is not told by now is not told any more.
    assert!(world.emails().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn slack_not_answering_marks_nothing() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    let connection = world.connect(project, "Slack", "xoxb-acme").await?;
    let ops = world.rule(project, "Slack", "ops").await?;
    refuse(
        &world.workspaces,
        &["/api/chat.postMessage"],
        200,
        json!({ "ok": false, "error": "ratelimited" }),
    );
    let incident = world.incident(project).await?;
    world.engine().post_message(&created(&incident)).await;
    assert_eq!(world.connection(connection).await?, WORKING);
    assert_eq!(world.rule_mark(ops).await?, WORKING);
    assert!(world.emails().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn microsoft_teams_marks_the_connection_an_admin_turned_off_and_the_channel_it_cannot_find(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    let connection = world.connect(project, "MicrosoftTeams", "graph").await?;
    let (gone, ops) = (Uuid::new_v4(), Uuid::new_v4());
    for (rule, name) in [(gone, "Gone"), (ops, "Ops")] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
                   "eventType", "workspaceType", "notificationRule")
               VALUES ($1, 1, $2, $3, 'Incident', 'MicrosoftTeams', '{}')"#,
        )
        .bind(rule)
        .bind(project)
        .bind(name)
        .execute(&world.pool)
        .await?;
    }
    let posts = world.posts();
    let blocks = [PostBlock::Markdown("Checkout is down".to_string())];
    let post_in = |names: &'static [&'static str], rule: Uuid| {
        let names: Vec<String> = names.iter().map(ToString::to_string).collect();
        let posts = posts.clone();
        let blocks = blocks.clone();
        async move {
            let rules = [PayloadRule {
                id: rule,
                is_broken: false,
            }];
            posts
                .post(
                    project,
                    &BotPost {
                        channel_names: &names,
                        team_id: Some(TEAM),
                        rules: &rules,
                        ..BotPost::new(WorkspaceType::MicrosoftTeams, &blocks)
                    },
                )
                .await
        }
    };

    // A channel the team does not have: its rule is marked, the connection is not.
    let posted = post_in(&["Gone"], gone).await;
    assert_eq!(posted.errors.len(), 1, "{posted:?}");
    assert_eq!(
        world.rule_mark(gone).await?,
        broken("Gone: ChannelNotFound")
    );
    assert_eq!(world.connection(connection).await?, WORKING);

    // The Bot Framework refusing the server's own bot is OneUptime Health's to say: no project's
    // connection is marked for it.
    refuse(
        &world.workspaces,
        &["POST /v3/conversations/"],
        401,
        json!({ "error": { "code": "Unauthorized", "message": "Authorization has been denied." } }),
    );
    let posted = post_in(&["Ops"], ops).await;
    assert!(posted.threads.is_empty(), "{posted:?}");
    assert_eq!(world.connection(connection).await?, WORKING);
    assert_eq!(world.rule_mark(ops).await?, WORKING);

    // A Teams admin turning the app off is the connection's.
    stop_refusing(&world.workspaces);
    refuse(
        &world.workspaces,
        &["POST /v3/conversations/"],
        403,
        json!({ "error": { "code": "BotDisabledByAdmin", "message": "The bot is disabled." } }),
    );
    post_in(&["Ops"], ops).await;
    assert_eq!(
        world.connection(connection).await?,
        broken("403 BotDisabledByAdmin")
    );
    assert_eq!(world.rule_mark(ops).await?, WORKING);
    assert_eq!(
        world.emails().await?,
        [
            "admin@acme.test: Microsoft Teams stopped taking OneUptime's posts for Acme",
            "owner@acme.test: Microsoft Teams stopped taking OneUptime's posts for Acme",
        ]
    );

    // Allowed again, a post that goes out clears it.
    stop_refusing(&world.workspaces);
    let posted = post_in(&["Ops"], ops).await;
    assert_eq!(posted.threads.len(), 1, "{posted:?}");
    assert_eq!(world.connection(connection).await?, WORKING);

    // The bot posts with the token it is given where the server's app is.
    let asked = world.workspaces.lock().asked.clone();
    let of_the_bot = "https://api.botframework.com/.default";
    let sign_ins: Vec<&String> = asked.iter().filter(|a| a.contains(of_the_bot)).collect();
    let there = format!("POST /{APP_TENANT}/oauth2/v2.0/token ");
    assert!(
        !sign_ins.is_empty() && sign_ins.iter().all(|asked| asked.starts_with(&there)),
        "{sign_ins:?}"
    );
    Ok(())
}

#[tokio::test]
async fn mattermost_marks_a_revoked_bot_token_and_an_archived_channel() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    let connection = world.connect(project, "Mattermost", "mm-token").await?;
    let archived = world.rule(project, "Mattermost", "old-room").await?;
    let working = world.rule(project, "Mattermost", "town-square").await?;
    refuse(
        &world.workspaces,
        &["POST /api/v4/posts", "oldroomaaaa"],
        400,
        json!({
            "id": "api.post.create_post.can_not_post_to_deleted.error",
            "message": "Can not post to deleted channel.",
        }),
    );
    let engine = world.engine();
    let incident = world.incident(project).await?;
    engine.post_message(&created(&incident)).await;
    assert_eq!(
        world.rule_mark(archived).await?,
        broken("old-room: 400 api.post.create_post.can_not_post_to_deleted.error")
    );
    assert_eq!(world.rule_mark(working).await?, WORKING);
    assert_eq!(world.connection(connection).await?, WORKING);

    // The bot's token revoked: the connection is marked and its owners and admins told.
    stop_refusing(&world.workspaces);
    refuse(
        &world.workspaces,
        &["mm-token"],
        401,
        json!({ "id": "api.context.session_expired.app_error", "message": "Invalid or expired session." }),
    );
    engine.post_message(&note(&incident)).await;
    assert_eq!(
        world.connection(connection).await?,
        broken("401 api.context.session_expired.app_error")
    );
    assert_eq!(
        world.emails().await?,
        [
            "admin@acme.test: Mattermost stopped taking OneUptime's posts for Acme",
            "owner@acme.test: Mattermost stopped taking OneUptime's posts for Acme",
        ]
    );
    // Refused for the connection, the rules' channels said nothing: the archived one stays marked
    // as it was, the other is not marked.
    assert!(world.rule_mark(archived).await?.is_broken);
    assert_eq!(world.rule_mark(working).await?, WORKING);
    Ok(())
}
