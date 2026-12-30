//! What somebody does in Slack or Microsoft Teams is done as the OneUptime member their chat
//! account is connected to, with what that member may do (Node's
//! `WorkspaceActionAuthorization`), against a real PostgreSQL and requests signed as Slack and
//! the Bot Framework sign them.
//!
//! A member who may do it does it, and what is written is theirs. Everybody else is refused
//! and changes nothing: an account that is not connected, a member whose role only reads, one
//! who left the project, a press on a record of a project the workspace is not connected to,
//! and a private incident they do not own. A command lists only what the member may read, and
//! nothing for an account that is not connected. Notification Logs name whoever pressed a button
//! that did something, and nobody whose press did nothing.
use crate::router_support::{router, send, until, Captured, FakeProvider, Reply, TestResult};
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use serde_json::{json, Map, Value};
use sha2::Sha256;
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const SLACK_SECRET: &str = "chat-actions-signing-secret";
const SLACK_TEAM: &str = "T0CHAT";
const OTHER_SLACK_TEAM: &str = "T0OTHER";
pub(crate) const TEAMS_TENANT: &str = "tenant-chat-actions";
pub(crate) const BOT_APP_ID: &str = "00000000-0000-0000-0000-0000000c4a75";

pub(crate) const RESPONDER: &str = "U0RESPONDER";
const VIEWER: &str = "U0VIEWER";
const LEFT: &str = "U0LEFT";
pub(crate) const STRANGER: &str = "U0STRANGER";
/// The channel the Slack buttons are pressed in.
pub(crate) const CHANNEL: &str = "C0INCIDENT";
pub(crate) const RESPONDER_TEAMS: &str = "aad-responder";
const VIEWER_TEAMS: &str = "aad-viewer";
/// The token the bot posts in a Teams conversation with.
const TEAMS_BOT_TOKEN: &str = "teams-bot-token";
/// The channel thread a Teams card was pressed in.
const TEAMS_CONVERSATION: &str = "19:incidents@thread.tacv2;messageid=1700000000000";

const NOT_A_MEMBER: &str = "Your OneUptime account is not a member of this project. Ask a Project Admin to invite you, then try again.";

fn service_of(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "chat-actions-test-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

/// A project with its states, its people and its records.
pub(crate) struct World {
    pub(crate) pool: PgPool,
    service: Arc<PgService>,
    pub(crate) project: Uuid,
    acknowledged: Uuid,
    pub(crate) responder: Uuid,
    incident: Uuid,
    private_incident: Uuid,
    /// An incident of a project the Slack workspace and the tenant are not connected to.
    elsewhere_incident: Uuid,
}

async fn exec(pool: &PgPool, sql: &str, binds: &[Value]) -> Result<(), sqlx::Error> {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()));
    for bind in binds {
        query = match bind {
            Value::String(text) => match Uuid::try_parse(text) {
                Ok(id) => query.bind(id),
                Err(_) => query.bind(text.clone()),
            },
            Value::Bool(flag) => query.bind(*flag),
            Value::Number(n) => query.bind(n.as_i64().unwrap_or_default()),
            other => query.bind(other.clone()),
        };
    }
    query.execute(pool).await.map(|_| ())
}

fn id() -> Uuid {
    Uuid::new_v4()
}

fn s(id: Uuid) -> Value {
    json!(id.to_string())
}

async fn project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let project = id();
    exec(
        pool,
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
        &[
            s(project),
            json!(name),
            json!(format!("p-{}", project.simple())),
        ],
    )
    .await?;
    Ok(project)
}

/// A team of the project granting `permission`, with `user` on it.
async fn team_with(
    pool: &PgPool,
    project: Uuid,
    permission: &str,
    user: Uuid,
    accepted: bool,
) -> Result<Uuid, sqlx::Error> {
    let team = id();
    exec(
        pool,
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        &[
            s(team),
            s(project),
            json!(permission),
            json!(format!("t-{}", team.simple())),
        ],
    )
    .await?;
    exec(
        pool,
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
           VALUES ($1, 1, $2, $3, $4, false, 'All')"#,
        &[s(id()), s(project), s(team), json!(permission)],
    )
    .await?;
    exec(
        pool,
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
        &[s(id()), s(project), s(team), s(user), json!(accepted)],
    )
    .await?;
    Ok(team)
}

async fn user(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let user = id();
    exec(
        pool,
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        &[
            s(user),
            json!(format!("{}@example.com", user.simple())),
            json!(name),
            json!(format!("u-{}", user.simple())),
        ],
    )
    .await?;
    Ok(user)
}

/// The project's connection to a workspace, written as the connect flow writes it.
async fn connect(
    service: &PgService,
    project: Uuid,
    workspace_type: &str,
    workspace_project_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let table = find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken")?;
    let mut row = Map::new();
    row.insert("projectId".to_owned(), json!(project.to_string()));
    row.insert("workspaceType".to_owned(), json!(workspace_type));
    row.insert("workspaceProjectId".to_owned(), json!(workspace_project_id));
    row.insert("authToken".to_owned(), json!("xoxb-chat-actions"));
    row.insert("miscData".to_owned(), json!({}));
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(())
}

/// A person's chat account, connected to their OneUptime account in the project.
async fn connect_account(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    workspace_type: &str,
    workspace_user_id: &str,
) -> Result<(), sqlx::Error> {
    exec(
        pool,
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, 'xoxp-user', '{}'::jsonb, NOW(), NOW(), 1)"#,
        &[
            s(id()),
            s(project),
            s(user),
            json!(workspace_type),
            json!(workspace_user_id),
        ],
    )
    .await
}

/// The project's incident states and a severity: (created, acknowledged, resolved, severity).
async fn states(pool: &PgPool, project: Uuid) -> Result<(Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let (created, acknowledged, resolved, severity) = (id(), id(), id(), id());
    for (state, name, order, flag) in [
        (created, "Created", 1, "isCreatedState"),
        (acknowledged, "Acknowledged", 2, "isAcknowledgedState"),
        (resolved, "Resolved", 3, "isResolvedState"),
    ] {
        exec(
            pool,
            &format!(
                r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "{flag}", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, '#000000', {order}, true, NOW(), NOW(), 1)"#
            ),
            &[
                s(state),
                s(project),
                json!(name),
                json!(format!("{}-{}", name.to_lowercase(), state.simple())),
            ],
        )
        .await?;
    }
    exec(
        pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', $3, '#ff0000', 1, NOW(), NOW(), 1)"#,
        &[
            s(severity),
            s(project),
            json!(format!("critical-{}", severity.simple())),
        ],
    )
    .await?;
    Ok((created, acknowledged, resolved, severity))
}

#[allow(clippy::too_many_arguments)]
async fn incident(
    pool: &PgPool,
    project: Uuid,
    state: Uuid,
    severity: Uuid,
    title: &str,
    is_private: bool,
    channel: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let incident = id();
    let channels = channel
        .map(|ch| json!([{ "id": ch, "name": "inc-channel", "workspaceType": "Slack" }]))
        .unwrap_or(Value::Null);
    exec(
        pool,
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate", "postUpdatesToWorkspaceChannels", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NOW(), NOW(), 1)"#,
        &[
            s(incident),
            s(project),
            json!(title),
            json!(format!("inc-{}", incident.simple())),
            s(state),
            s(severity),
            json!(is_private),
            channels,
        ],
    )
    .await?;
    Ok(incident)
}

/// The world, on the fresh database `pool` (whose guard the test holds).
pub(crate) async fn world(pool: PgPool) -> Result<World, Box<dyn std::error::Error>> {
    let service = service_of(&pool);
    let project = project(&pool, "Payments").await?;
    let (created, acknowledged, _resolved, severity) = states(&pool, project).await?;

    let responder = user(&pool, "Rita Responder").await?;
    team_with(&pool, project, "ProjectMember", responder, true).await?;
    let viewer = user(&pool, "Vic Viewer").await?;
    team_with(&pool, project, "Viewer", viewer, true).await?;
    let left = user(&pool, "Lee Left").await?;
    let left_team = team_with(&pool, project, "ProjectMember", left, true).await?;
    exec(
        &pool,
        r#"UPDATE "TeamMember" SET "deletedAt" = NOW() WHERE "teamId" = $1"#,
        &[s(left_team)],
    )
    .await?;

    connect(&service, project, "Slack", SLACK_TEAM).await?;
    connect(&service, project, "MicrosoftTeams", TEAMS_TENANT).await?;
    connect_account(&pool, project, responder, "Slack", RESPONDER).await?;
    connect_account(&pool, project, viewer, "Slack", VIEWER).await?;
    connect_account(&pool, project, left, "Slack", LEFT).await?;
    connect_account(&pool, project, responder, "MicrosoftTeams", RESPONDER_TEAMS).await?;
    connect_account(&pool, project, viewer, "MicrosoftTeams", VIEWER_TEAMS).await?;

    let incident = incident(
        &pool,
        project,
        created,
        severity,
        "Checkout is down",
        false,
        Some(CHANNEL),
    )
    .await?;
    let private_incident = incident_private(&pool, project, created, severity).await?;

    // A project of somebody else, whose Slack workspace is another one.
    let elsewhere = project_elsewhere(&pool, &service, responder).await?;

    Ok(World {
        pool,
        service,
        project,
        acknowledged,
        responder,
        incident,
        private_incident,
        elsewhere_incident: elsewhere,
    })
}

async fn incident_private(
    pool: &PgPool,
    project: Uuid,
    created: Uuid,
    severity: Uuid,
) -> Result<Uuid, sqlx::Error> {
    incident(
        pool,
        project,
        created,
        severity,
        "Payroll export leaked",
        true,
        None,
    )
    .await
}

/// A project connected to another Slack workspace, where the responder is a member too.
async fn project_elsewhere(
    pool: &PgPool,
    service: &PgService,
    responder: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project = project(pool, "Elsewhere").await?;
    let (created, _ack, _resolved, severity) = states(pool, project).await?;
    team_with(pool, project, "ProjectMember", responder, true).await?;
    connect(service, project, "Slack", OTHER_SLACK_TEAM).await?;
    connect_account(pool, project, responder, "Slack", RESPONDER).await?;
    Ok(incident(
        pool,
        project,
        created,
        severity,
        "Another project's incident",
        false,
        None,
    )
    .await?)
}

fn slack_signature(timestamp: i64, body: &str) -> Result<String, hmac::digest::InvalidLength> {
    let mut mac = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes())?;
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    Ok(format!("v0={}", hex::encode(mac.finalize().into_bytes())))
}

/// The router, with Slack's Web API faked at `slack`.
fn app(world: &World, slack: &FakeProvider, verifier: Option<BotFrameworkTokenVerifier>) -> Router {
    router(state(world, slack, verifier))
}

pub(crate) fn state(
    world: &World,
    slack: &FakeProvider,
    verifier: Option<BotFrameworkTokenVerifier>,
) -> NotificationRouterState {
    NotificationRouterState {
        slack_signing_secret: Some(SLACK_SECRET.to_owned()),
        slack_client: Some(Arc::new(SlackClient::new(slack.base_url.clone(), false))),
        bot_verifier: verifier.map(Arc::new),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(world.pool.clone(), Arc::clone(&world.service), None)
}

/// A request signed as Slack signs it.
async fn slack_post(
    app: &Router,
    path: &str,
    body: &str,
    content_type: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let timestamp = Utc::now().timestamp();
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", content_type)
        .header("x-slack-request-timestamp", timestamp.to_string())
        .header("x-slack-signature", slack_signature(timestamp, body)?)
        .body(Body::from(body.to_owned()))?;
    send(app, request).await
}

/// A press of a button in the incident's channel, by the Slack account `person`, returning
/// the HTTP 200 acknowledgement augmented with the asynchronous `response_url` reply (if any)
/// once the background action completes (#21679).
pub(crate) async fn press(
    app: &Router,
    slack: &FakeProvider,
    person: &str,
    action_id: &str,
    value: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let before = slack.requests().len();
    let payload = json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": person },
        "channel": { "id": CHANNEL },
        "response_url": format!("{}/answers", slack.base_url),
        "trigger_id": format!("trigger-{}", Uuid::new_v4().simple()),
        "actions": [{ "action_id": action_id, "value": value }]
    });
    let body = format!(
        "payload={}",
        url::form_urlencoded::byte_serialize(payload.to_string().as_bytes()).collect::<String>()
    );
    let reply = slack_post(
        app,
        "/api/slack/actions",
        &body,
        "application/x-www-form-urlencoded",
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    ou_notifications::router::finish_slack_background_actions().await;
    let requests = slack.requests();
    if let Some(answered) = requests[before..]
        .iter()
        .find(|request| request.path == "/answers")
    {
        let posted: Value = serde_json::from_slice(&answered.body)?;
        let text = posted["text"].as_str().unwrap_or_default();
        return Ok(json!({ "ok": true, "message": text }));
    }
    Ok(reply.json()?)
}

/// A press without `response_url` (used for modal-opening buttons that answer via
/// `chat.postEphemeral` / `views.open`).
async fn press_without_response_url(
    app: &Router,
    person: &str,
    action_id: &str,
    value: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let payload = json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": person },
        "channel": { "id": CHANNEL },
        "trigger_id": format!("trigger-{}", Uuid::new_v4().simple()),
        "actions": [{ "action_id": action_id, "value": value }]
    });
    let body = format!(
        "payload={}",
        url::form_urlencoded::byte_serialize(payload.to_string().as_bytes()).collect::<String>()
    );
    let reply = slack_post(
        app,
        "/api/slack/actions",
        &body,
        "application/x-www-form-urlencoded",
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    Ok(reply.json()?)
}

/// The state timeline rows of `incident`: (state, who wrote it).
async fn timeline(pool: &PgPool, incident: Uuid) -> Result<Vec<(Uuid, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "incidentStateId", "createdByUserId" FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
    )
    .bind(incident)
    .fetch_all(pool)
    .await
}

/// The private notes of `incident`: (note, who wrote it).
async fn notes(pool: &PgPool, incident: Uuid) -> Result<Vec<(String, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "note", "createdByUserId" FROM "IncidentInternalNote"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt""#,
    )
    .bind(incident)
    .fetch_all(pool)
    .await
}

/// What Slack was sent at `path`.
fn sent(slack: &FakeProvider, path: &str) -> Vec<Captured> {
    let requests = slack.requests().into_iter();
    requests.filter(|request| request.path == path).collect()
}

pub(crate) fn message(answer: &Value) -> &str {
    answer["message"].as_str().unwrap_or_default()
}

/// An alert, an episode of incidents, one of alerts and a maintenance event of the incident's
/// project, each in the first state of its kind.
async fn other_records(world: &World) -> Result<[Uuid; 4], sqlx::Error> {
    let records = [id(), id(), id(), id()];
    let incident = s(world.incident);
    for states in [
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version")
           SELECT gen_random_uuid(), s."projectId", s."name", s."color", s."order", s."isCreatedState", s."isAcknowledgedState", s."isResolvedState", 1
           FROM "IncidentState" s JOIN "Incident" i ON i."projectId" = s."projectId" WHERE i."_id" = $1"#,
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
           SELECT gen_random_uuid(), s."projectId", s."name", s."slug", s."color", s."order", 1
           FROM "IncidentSeverity" s JOIN "Incident" i ON i."projectId" = s."projectId" WHERE i."_id" = $1"#,
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order", "isScheduledState", "isOngoingState", "isEndedState", "isResolvedState", "version")
           SELECT gen_random_uuid(), i."projectId", s.name, s.name, '#000000', s.nth, s.nth = 1, s.nth = 2, s.nth = 3, s.nth = 4, 1
           FROM "Incident" i, (VALUES ('Scheduled', 1), ('Ongoing', 2), ('Ended', 3), ('Completed', 4)) AS s(name, nth) WHERE i."_id" = $1"#,
    ] {
        exec(&world.pool, states, std::slice::from_ref(&incident)).await?;
    }
    let of_the_incident = r#"INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "version")
        SELECT $1, "projectId", 'Checkout keeps failing', "currentIncidentStateId", "incidentSeverityId", 1 FROM "Incident" WHERE "_id" = $2"#;
    let [alert, incident_episode, alert_episode, event] = records;
    exec(
        &world.pool,
        of_the_incident,
        &[s(incident_episode), incident],
    )
    .await?;
    for (record, row) in [
        (
            alert,
            r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "version")
               SELECT $1, s."projectId", 'Checkout is slow', s."_id", v."_id", 1 FROM "AlertState" s, "AlertSeverity" v WHERE s."isCreatedState""#,
        ),
        (
            alert_episode,
            r#"INSERT INTO "AlertEpisode" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "version")
               SELECT $1, s."projectId", 'Checkout stays slow', s."_id", v."_id", 1 FROM "AlertState" s, "AlertSeverity" v WHERE s."isCreatedState""#,
        ),
        (
            event,
            r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug", "startsAt", "endsAt", "currentScheduledMaintenanceStateId", "version")
               SELECT $1, s."projectId", 'Database upgrade', 'database-upgrade', NOW(), NOW() + INTERVAL '1 hour', s."_id", 1 FROM "ScheduledMaintenanceState" s WHERE s."isScheduledState""#,
        ),
    ] {
        exec(&world.pool, row, &[s(record)]).await?;
    }
    Ok(records)
}

/// A button's row in Notification Logs: what it says, the workspace, the channel, who pressed it,
/// and the record's column with its id.
pub(crate) type Pressed = (String, String, Option<String>, Option<Uuid>, Value);

/// Every button's row in Notification Logs, oldest first.
pub(crate) async fn pressed(pool: &PgPool) -> Result<Vec<Pressed>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "message", "workspaceType", "channelId", "userId",
                  jsonb_strip_nulls(jsonb_build_object(
                      'incidentId', "incidentId", 'alertId', "alertId",
                      'incidentEpisodeId', "incidentEpisodeId", 'alertEpisodeId', "alertEpisodeId",
                      'scheduledMaintenanceId', "scheduledMaintenanceId"))
           FROM "WorkspaceNotificationLog"
           WHERE "actionType" = 'ButtonPressed' AND "status" = 'Success' ORDER BY "createdAt""#,
    )
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn a_slack_button_acknowledges_an_incident_as_the_member_who_pressed_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);

    let answer = press(
        &app,
        &slack,
        RESPONDER,
        "AcknowledgeIncident",
        &world.incident.to_string(),
    )
    .await?;

    // The card and the channel show it: nobody is told it again.
    assert_eq!(message(&answer), "");
    assert_eq!(slack.requests().len(), 0);
    assert_eq!(
        timeline(&world.pool, world.incident).await?,
        vec![(world.acknowledged, Some(world.responder))]
    );
    Ok(())
}

/// Somebody was faster, or pressed twice: what the incident is already is said, also in a state of
/// the project's own that is placed after it, and nothing is written. A press that moves it says
/// nothing.
#[tokio::test]
async fn a_button_on_an_incident_that_is_there_already_says_so() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let incident = world.incident.to_string();
    for (name, order) in [("Monitoring", 25), ("Closed", 35)] {
        exec(
            &world.pool,
            &format!(
                r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
                   SELECT $1, "projectId", $2, $3, '#000000', {order}, NOW(), NOW(), 1 FROM "Incident" WHERE "_id" = $4"#
            ),
            &[
                s(id()),
                json!(name),
                json!(format!("{}-{}", name.to_lowercase(), id().simple())),
                s(world.incident),
            ],
        )
        .await?;
    }
    // The states' places, with room for the project's own between them.
    exec(
        &world.pool,
        r#"UPDATE "IncidentState" SET "order" = "order" * 10 WHERE "order" < 10"#,
        &[],
    )
    .await?;

    for (state, action, said) in [
        ("Created", "AcknowledgeIncident", ""),
        (
            "Acknowledged",
            "AcknowledgeIncident",
            "Incident is already acknowledged",
        ),
        (
            "Monitoring",
            "AcknowledgeIncident",
            "Incident is already acknowledged",
        ),
        ("Monitoring", "ResolveIncident", ""),
        (
            "Resolved",
            "AcknowledgeIncident",
            "Incident is already resolved",
        ),
        (
            "Resolved",
            "ResolveIncident",
            "Incident is already resolved",
        ),
        (
            "Closed",
            "AcknowledgeIncident",
            "Incident is already resolved",
        ),
        ("Closed", "ResolveIncident", "Incident is already resolved"),
    ] {
        exec(
            &world.pool,
            r#"DELETE FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
            &[s(world.incident)],
        )
        .await?;
        exec(
            &world.pool,
            r#"UPDATE "Incident" i SET "currentIncidentStateId" = s."_id" FROM "IncidentState" s
               WHERE i."_id" = $1 AND s."projectId" = i."projectId" AND s."name" = $2"#,
            &[s(world.incident), json!(state)],
        )
        .await?;
        let answer = press(&app, &slack, RESPONDER, action, &incident).await?;
        assert_eq!(message(&answer), said, "{action} in {state}");
        assert_eq!(
            timeline(&world.pool, world.incident).await?.len(),
            usize::from(said.is_empty()),
            "{action} in {state}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_slack_button_changes_nothing_for_anybody_who_may_not_change_the_incident() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let incident = world.incident.to_string();

    // An account that is not connected to anybody in OneUptime.
    let answer = press(&app, &slack, STRANGER, "AcknowledgeIncident", &incident).await?;
    assert_eq!(
        message(&answer),
        "Connect your Slack account to acknowledge this incident"
    );

    // A member whose role only reads.
    let answer = press(&app, &slack, VIEWER, "ResolveIncident", &incident).await?;
    assert!(
        message(&answer).starts_with("You do not have permission to resolve this incident."),
        "{answer}"
    );

    // Somebody who left the project, their Slack account still connected.
    let answer = press(&app, &slack, LEFT, "AcknowledgeIncident", &incident).await?;
    assert_eq!(message(&answer), NOT_A_MEMBER);

    // A private incident the member does not own.
    let answer = press(
        &app,
        &slack,
        RESPONDER,
        "AcknowledgeIncident",
        &world.private_incident.to_string(),
    )
    .await?;
    assert_eq!(
        message(&answer),
        "You do not have permission to acknowledge this incident: this incident is private, so only its owners, Project Owners and Project Admins can see it. Ask one of them to add you as an owner."
    );

    // An incident of a project this Slack workspace is not connected to, though the member is
    // in that project too: answered as not found, and left alone.
    let answer = press(
        &app,
        &slack,
        RESPONDER,
        "AcknowledgeIncident",
        &world.elsewhere_incident.to_string(),
    )
    .await?;
    assert_eq!(
        message(&answer),
        "Could not acknowledge this incident: the incident was not found. It may have been deleted."
    );

    for incident in [
        world.incident,
        world.private_incident,
        world.elsewhere_incident,
    ] {
        assert_eq!(timeline(&world.pool, incident).await?, vec![]);
    }
    assert_eq!(pressed(&world.pool).await?, vec![]);
    Ok(())
}

/// Notification Logs name who moved a record with a button, the channel and the record, for every
/// kind of record a chat can move (#17478).
#[tokio::test]
async fn notification_logs_name_who_moved_a_record_with_a_button() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let incident = world.incident;
    let [alert, incident_episode, alert_episode, event] = other_records(&world).await?;

    let mut expected = Vec::new();
    for (column, record, moves) in [
        (
            "incidentId",
            incident,
            [
                ("AcknowledgeIncident", "acknowledge_incident"),
                ("ResolveIncident", "resolve_incident"),
            ],
        ),
        (
            "alertId",
            alert,
            [
                ("AcknowledgeAlert", "acknowledge_alert"),
                ("ResolveAlert", "resolve_alert"),
            ],
        ),
        (
            "incidentEpisodeId",
            incident_episode,
            [
                ("AcknowledgeIncidentEpisode", "acknowledge_incident_episode"),
                ("ResolveIncidentEpisode", "resolve_incident_episode"),
            ],
        ),
        (
            "alertEpisodeId",
            alert_episode,
            [
                ("AcknowledgeAlertEpisode", "acknowledge_alert_episode"),
                ("ResolveAlertEpisode", "resolve_alert_episode"),
            ],
        ),
        (
            "scheduledMaintenanceId",
            event,
            [
                ("MarkAsOngoing", "mark_scheduled_maintenance_as_ongoing"),
                ("MarkAsComplete", "mark_scheduled_maintenance_as_complete"),
            ],
        ),
    ] {
        for (action, button) in moves {
            press(&app, &slack, RESPONDER, action, &record.to_string()).await?;
            expected.push((
                format!("User pressed button: {button}"),
                "Slack".to_owned(),
                Some(CHANNEL.to_owned()),
                Some(world.responder),
                json!({ column: record.to_string() }),
            ));
            // The work goes on behind the request.
            let mut logged = pressed(&world.pool).await?;
            for _ in 0..400 {
                if logged.len() >= expected.len() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                logged = pressed(&world.pool).await?;
            }
            assert_eq!(logged, expected, "{action}");
        }
    }
    Ok(())
}

/// What Slack shows somebody who pressed a button with a response URL: the text of its blocks.
/// Nothing where the press was not answered.
async fn told_in_slack(
    app: &Router,
    slack: &FakeProvider,
    person: &str,
    action_id: &str,
    record: Uuid,
) -> Result<String, Box<dyn std::error::Error>> {
    let payload = json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": person },
        "channel": { "id": CHANNEL },
        "trigger_id": Uuid::new_v4(),
        "response_url": format!("{}/answers", slack.base_url),
        "actions": [{ "action_id": action_id, "value": record.to_string() }]
    });
    let payload = payload.to_string();
    let body: String = url::form_urlencoded::byte_serialize(payload.as_bytes()).collect();
    let body = format!("payload={body}");
    let form = "application/x-www-form-urlencoded";
    let before = slack.requests().len();
    let reply = slack_post(app, "/api/slack/actions", &body, form).await?;
    assert_eq!(reply.status, StatusCode::OK);
    ou_notifications::router::finish_slack_background_actions().await;
    let requests = slack.requests();
    let Some(answered) = requests.get(before) else {
        return Ok(String::new());
    };
    assert_eq!(answered.path, "/answers");
    let answer: Value = serde_json::from_slice(&answered.body)?;
    assert_eq!(answer["response_type"], "ephemeral");
    let text = answer["blocks"][0]["text"]["text"].as_str();
    Ok(text.unwrap_or_default().to_owned())
}

/// Puts a record in the state its newest timeline row names, as the domain that keeps the records
/// does: it is not in this crate.
async fn follow_the_timeline(pool: &PgPool, table: &str, record: Uuid) -> Result<(), sqlx::Error> {
    let kind = if table == "Incident" {
        "incident"
    } else {
        "scheduledMaintenance"
    };
    let update = format!(
        r#"UPDATE "{table}" SET "current{table}StateId" =
               (SELECT "{kind}StateId" FROM "{table}StateTimeline" WHERE "{kind}Id" = $1
                ORDER BY "createdAt" DESC LIMIT 1)
           WHERE "_id" = $1"#
    );
    exec(pool, &update, &[s(record)]).await
}

/// The moment Slack draws in each reader's zone, with what it shows where it cannot.
fn slack_time(at: DateTime<Utc>) -> String {
    let clock = at.format("%H:%M UTC");
    format!("<!date^{}^{{time}}|{clock}>", at.timestamp())
}

/// Whoever comes too late is told who was first and when, and nothing changes; whoever may not do
/// it is told that and no more (#16932).
#[tokio::test]
async fn a_late_press_says_who_was_first_and_when() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let (incident, me) = (world.incident, RESPONDER);
    let name = r#"SELECT "name" FROM "User" WHERE "_id" = $1"#;
    let name: String = sqlx::query_scalar(name)
        .bind(world.responder)
        .fetch_one(&world.pool)
        .await?;

    let told = told_in_slack(&app, &slack, me, "AcknowledgeIncident", incident).await?;
    assert_eq!(told, "");
    follow_the_timeline(&world.pool, "Incident", incident).await?;
    let since = r#"SELECT MAX(COALESCE("startsAt", "createdAt")) FROM "IncidentStateTimeline"
                   WHERE "incidentId" = $1"#;
    let acknowledged: DateTime<Utc> = sqlx::query_scalar(since)
        .bind(incident)
        .fetch_one(&world.pool)
        .await?;
    let told = told_in_slack(&app, &slack, me, "AcknowledgeIncident", incident).await?;
    let at = slack_time(acknowledged);
    assert_eq!(
        told,
        format!("✅ *Incident* was already acknowledged by *{name}* at {at}.")
    );

    told_in_slack(&app, &slack, me, "ResolveIncident", incident).await?;
    follow_the_timeline(&world.pool, "Incident", incident).await?;
    for late in ["AcknowledgeIncident", "ResolveIncident"] {
        let told = told_in_slack(&app, &slack, me, late, incident).await?;
        let expected = format!("✅ *Incident* was already resolved by *{name}* at ");
        assert!(told.starts_with(&expected), "{late}: {told}");
    }
    let told = told_in_slack(&app, &slack, VIEWER, "AcknowledgeIncident", incident).await?;
    assert!(
        told.starts_with("You do not have permission to acknowledge this incident."),
        "{told}"
    );

    assert_eq!(timeline(&world.pool, incident).await?.len(), 2);
    // Notification Logs have what was done, and nothing of the late ones.
    assert_eq!(pressed(&world.pool).await?.len(), 2);
    Ok(())
}

/// Mark as Completed completes a maintenance event, as the Dashboard's button does, also one that
/// has ended; on one that is complete it says who completed it and when (#17049).
#[tokio::test]
async fn mark_as_completed_completes_a_maintenance_event() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let [_, _, _, event] = other_records(&world).await?;
    let end = r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" =
                     (SELECT "_id" FROM "ScheduledMaintenanceState" WHERE "isEndedState")
                 WHERE "_id" = $1"#;
    exec(&world.pool, end, &[s(event)]).await?;

    let told = told_in_slack(&app, &slack, RESPONDER, "MarkAsOngoing", event).await?;
    assert_eq!(told, "✅ *Scheduled Maintenance* has already started.");
    let told = told_in_slack(&app, &slack, RESPONDER, "MarkAsComplete", event).await?;
    assert_eq!(told, "");
    let states: Vec<String> = sqlx::query_scalar(
        r#"SELECT s."name" FROM "ScheduledMaintenanceStateTimeline" t
           JOIN "ScheduledMaintenanceState" s ON s."_id" = t."scheduledMaintenanceStateId"
           WHERE t."scheduledMaintenanceId" = $1"#,
    )
    .bind(event)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(states, ["Completed"]);
    follow_the_timeline(&world.pool, "ScheduledMaintenance", event).await?;

    let told = told_in_slack(&app, &slack, RESPONDER, "MarkAsComplete", event).await?;
    assert!(
        told.starts_with("✅ *Scheduled Maintenance* was already completed by *"),
        "{told}"
    );
    Ok(())
}

/// A button does its work also while Notification Logs cannot be written (#17478).
#[tokio::test]
async fn a_button_works_while_notification_logs_cannot_be_written() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let no_log = r#"ALTER TABLE "WorkspaceNotificationLog" RENAME TO "Away""#;
    exec(&world.pool, no_log, &[]).await?;

    let incident = world.incident.to_string();
    let answer = press(&app, &slack, RESPONDER, "AcknowledgeIncident", &incident).await?;

    // The card and the channel show it: nobody is told it again.
    assert_eq!(message(&answer), "");
    assert_eq!(slack.requests().len(), 0);
    assert_eq!(
        timeline(&world.pool, world.incident).await?,
        vec![(world.acknowledged, Some(world.responder))]
    );
    Ok(())
}

/// A playbook step's button whose value this installation did not sign decides nothing, for
/// anybody: the run's own decision is reached only with a signed value (the decision itself is
/// tested where the Security product makes it, `ou-domain-platform`).
#[tokio::test]
async fn a_playbook_button_this_installation_did_not_sign_decides_nothing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);

    let value = json!({ "runId": Uuid::new_v4().to_string(), "stepIndex": 0 }).to_string();
    for person in [RESPONDER, STRANGER] {
        for action in [
            "ApproveSecurityPlaybookStep",
            "ViewApproveSomeSecurityPlaybookStep",
            "RejectSecurityPlaybookStep",
        ] {
            let answer = press(&app, &slack, person, action, &value).await?;
            assert_eq!(
                message(&answer),
                "This button does not name an approval OneUptime can check, so nothing was done. Open the case in OneUptime to decide there."
            );
        }
    }
    Ok(())
}

/// What the Slack account `person` is told, and nobody else sees, once they sent the form that adds
/// a private note to `incident`. They opened it on a message that only they see, so that they are
/// also told when it worked.
async fn submit_note(
    app: &Router,
    slack: &FakeProvider,
    person: &str,
    incident: Uuid,
    note: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let opened_in = json!({
        "oneuptime": 1, "value": incident, "channelId": CHANNEL, "private": 1,
    });
    let payload = json!({
        "type": "view_submission",
        "team": { "id": SLACK_TEAM },
        "user": { "id": person },
        "view": {
            "callback_id": "SubmitIncidentNote",
            "private_metadata": opened_in.to_string(),
            "state": { "values": {
                "noteType": { "noteType": { "selected_option": { "value": "private" } } },
                "note": { "note": { "value": note } }
            } }
        }
    });
    let body = format!(
        "payload={}",
        url::form_urlencoded::byte_serialize(payload.to_string().as_bytes()).collect::<String>()
    );
    let told = || sent(slack, "/chat.postEphemeral");
    let before = told().len();
    let reply = slack_post(
        app,
        "/api/slack/actions",
        &body,
        "application/x-www-form-urlencoded",
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    // Slack waits three seconds: the form closes, and the note is added behind the answer.
    assert_eq!(reply.json()?, json!({ "response_action": "clear" }));
    until(|| told().len() > before).await;
    let answers = told();
    let [answer] = &answers[before..] else {
        return Err(format!("{answers:?}").into());
    };
    let answer = answer.json()?;
    assert_eq!(answer["user"], person);
    assert_eq!(answer["channel"], CHANNEL);
    Ok(answer["text"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test]
async fn a_note_form_saves_the_note_as_its_member_and_tells_anybody_else_why_not() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let incident = world.incident;

    let saved = submit_note(&app, &slack, RESPONDER, incident, "Rolled back the deploy.");
    assert_eq!(saved.await?, "You added a private note to Incident");
    let refused = submit_note(&app, &slack, VIEWER, incident, "I only read.").await?;
    assert!(
        refused.starts_with("You do not have permission to add a private note to this incident."),
        "{refused}"
    );
    let stranger = submit_note(&app, &slack, STRANGER, incident, "Hello.").await?;
    assert_eq!(
        stranger,
        "Connect your Slack account to add a note to this incident"
    );

    assert_eq!(
        notes(&world.pool, incident).await?,
        vec![("Rolled back the deploy.".to_owned(), Some(world.responder))]
    );
    Ok(())
}

/// Every button that OneUptime ever wrote on an incident's card opens the form, for a member who
/// could save the note. Anybody else is told why not, and nobody else sees it.
#[tokio::test]
async fn a_note_form_is_opened_only_for_a_member_who_could_save_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let incident = world.incident.to_string();

    for (told, (person, why)) in [
        (
            VIEWER,
            "You do not have permission to add a private note to this incident.",
        ),
        (
            STRANGER,
            "Connect your Slack account to add a note to this incident",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let answer =
            press_without_response_url(&app, person, "ViewAddIncidentNote", &incident).await?;
        assert_eq!(message(&answer), "");
        until(|| sent(&slack, "/chat.postEphemeral").len() > told).await;
        let answers = sent(&slack, "/chat.postEphemeral");
        assert_eq!(answers.len(), told + 1, "{answers:?}");
        let answer = answers[told].json()?;
        assert_eq!(answer["user"], person);
        let text = answer["text"].as_str().unwrap_or_default();
        assert!(text.starts_with(why), "{text}");
    }
    assert!(sent(&slack, "/views.open").is_empty(), "no form was opened");

    for (opened, action_id) in ["ViewAddIncidentNote", "AddIncidentNote"]
        .into_iter()
        .enumerate()
    {
        press_without_response_url(&app, RESPONDER, action_id, &incident).await?;
        until(|| sent(&slack, "/views.open").len() > opened).await;
        let forms = sent(&slack, "/views.open");
        assert_eq!(forms.len(), opened + 1, "{action_id}: {forms:?}");
        let view = &forms[opened].json()?["view"];
        assert_eq!(view["callback_id"], "SubmitIncidentNote");
        let metadata = view["private_metadata"].as_str().unwrap_or_default();
        let metadata: Value = serde_json::from_str(metadata)?;
        assert_eq!(metadata["value"], incident);
        assert_eq!(metadata["channelId"], CHANNEL);
    }
    assert_eq!(sent(&slack, "/chat.postEphemeral").len(), 2);
    Ok(())
}

/// `person` reacts to the message at `ts` in the incident's channel.
async fn react(app: &Router, person: &str, reaction: &str, ts: &str) -> TestResult {
    let event = json!({
        "type": "event_callback",
        "team_id": SLACK_TEAM,
        "event_id": format!("Ev{}", Uuid::new_v4().simple()),
        "event": {
            "type": "reaction_added",
            "user": person,
            "reaction": reaction,
            "item": { "type": "message", "channel": CHANNEL, "ts": ts }
        }
    });
    let reply = slack_post(
        app,
        "/api/slack/events",
        &event.to_string(),
        "application/json",
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn a_pin_saves_a_message_as_a_note_only_for_a_member_who_may_add_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    // Every message says when it was written.
    let slack = FakeProvider::answering(|asked| {
        let answer = match (asked.path.as_str(), asked.form_value("latest")) {
            ("/conversations.history", Some(ts)) => {
                json!({ "ok": true, "messages": [{ "ts": ts, "text": format!("At {ts}") }] })
            }
            _ => json!({ "ok": true }),
        };
        (StatusCode::OK, answer.to_string())
    })
    .await?;
    let app = app(&world, &slack, None);
    let told = |count: usize| {
        let slack = &slack;
        async move {
            until(|| sent(slack, "/chat.postEphemeral").len() >= count).await;
            let told = sent(slack, "/chat.postEphemeral");
            told.iter()
                .map(Captured::json)
                .collect::<Result<Vec<_>, _>>()
        }
    };
    // What is saved is confirmed in the message's thread.
    let confirmed = |ts: &'static str| {
        let slack = &slack;
        async move {
            let is_confirmed = || {
                let posted = sent(slack, "/chat.postMessage").into_iter();
                let mut posted = posted.filter_map(|posted| posted.json().ok());
                posted.any(|posted| posted["thread_ts"] == ts)
            };
            until(is_confirmed).await;
            assert!(is_confirmed(), "{ts} is not confirmed");
        }
    };

    react(&app, STRANGER, "pushpin", "1700000000.000100").await?;
    told(1).await?;
    react(&app, VIEWER, "pushpin", "1700000000.000200").await?;
    told(2).await?;
    react(&app, RESPONDER, "pushpin", "1700000000.000300").await?;
    confirmed("1700000000.000300").await;
    // Pinned again, by whoever: the message is saved once, saying which message it was.
    react(&app, RESPONDER, "round_pushpin", "1700000000.000300").await?;
    react(&app, RESPONDER, "pushpin", "1700000000.000400").await?;
    confirmed("1700000000.000400").await;

    let by_responder = |ts: &str| (format!("At {ts}"), Some(world.responder));
    assert_eq!(
        notes(&world.pool, world.incident).await?,
        [
            by_responder("1700000000.000300"),
            by_responder("1700000000.000400")
        ]
    );
    let from: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "postedFromSlackMessageId" FROM "IncidentInternalNote"
           WHERE "incidentId" = $1 ORDER BY "createdAt""#,
    )
    .bind(world.incident)
    .fetch_all(&world.pool)
    .await?;
    let message = |ts: &str| Some(format!("{CHANNEL}:{ts}"));
    assert_eq!(
        from,
        [message("1700000000.000300"), message("1700000000.000400")]
    );
    // Those refused are told why, only them, in the channel.
    let told = told(2).await?;
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(told[0]["user"], STRANGER);
    assert_eq!(
        told[0]["text"],
        "Connect your Slack account to save the message you pinned as a private note on this incident"
    );
    assert_eq!(told[1]["user"], VIEWER);
    let refused = told[1]["text"].as_str().unwrap_or_default();
    // And who may give it, as every refusal in a chat says it.
    assert!(
        refused.starts_with("You do not have permission to add a private note to this incident. ")
            && refused.contains("Create Incident Internal Note"),
        "{refused}"
    );
    Ok(())
}

/// `/oneuptime <text>`, typed in the incident's channel by the Slack account `person`, and what
/// they alone are told: at once, or behind the request.
async fn command(
    app: &Router,
    slack: &FakeProvider,
    person: &str,
    text: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    const ANSWERS: &str = "/answers";
    let before = sent(slack, ANSWERS).len();
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("command", "/oneuptime"),
            ("text", text),
            ("team_id", SLACK_TEAM),
            ("user_id", person),
            ("channel_id", CHANNEL),
            ("response_url", &format!("{}{ANSWERS}", slack.base_url)),
        ])
        .finish();
    let form = "application/x-www-form-urlencoded";
    let reply = slack_post(app, "/api/slack/command", &body, form).await?;
    assert_eq!(reply.status, StatusCode::OK);
    if !reply.body.is_empty() {
        return Ok(reply.text());
    }
    until(|| sent(slack, ANSWERS).len() > before).await;
    let answers = sent(slack, ANSWERS);
    let answer = answers.get(before).ok_or("no answer")?.json()?;
    assert_eq!(answer["response_type"], "ephemeral");
    Ok(answer.to_string())
}

#[tokio::test]
async fn a_command_shows_only_what_the_member_may_read() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);

    // In the incident's own channel.
    let shown = command(&app, &slack, RESPONDER, "incident").await?;
    assert!(shown.contains("Checkout is down"), "{shown}");
    for (person, why) in [
        (
            STRANGER,
            "Connect your Slack account to declare an incident",
        ),
        (LEFT, NOT_A_MEMBER),
    ] {
        let refused = command(&app, &slack, person, "incident").await?;
        assert!(refused.contains(why), "{refused}");
        assert!(!refused.contains("Checkout is down"), "{refused}");
    }

    // The Home lists what is open: no private incident they do not own, and none of a project
    // that is connected to another workspace.
    let opened = json!({
        "type": "event_callback",
        "team_id": SLACK_TEAM,
        "event": { "type": "app_home_opened", "user": RESPONDER, "tab": "home" },
    });
    let events = "/api/slack/events";
    slack_post(&app, events, &opened.to_string(), "application/json").await?;
    until(|| !sent(&slack, "/views.publish").is_empty()).await;
    let homes = sent(&slack, "/views.publish");
    let listed = homes.first().ok_or("no Home was drawn")?.json()?;
    let listed = listed.to_string();
    assert!(listed.contains("Checkout is down"), "{listed}");
    assert!(!listed.contains("Payroll export leaked"), "{listed}");
    assert!(!listed.contains("Another project's incident"), "{listed}");

    let on_call = command(&app, &slack, RESPONDER, "oncall").await?;
    assert!(on_call.contains("No on-call schedules yet."), "{on_call}");

    // A question is not answered with OneUptime AI on this server yet, and says so rather than
    // showing the member's records in its place (#15091).
    let asked = command(&app, &slack, RESPONDER, "ask why is checkout slow?").await?;
    assert!(
        asked.contains(ou_notifications::router::CHAT_AI_NOT_AVAILABLE),
        "{asked}"
    );
    assert!(!asked.contains("Checkout is down"), "{asked}");
    Ok(())
}

#[tokio::test]
async fn a_menu_offers_choices_only_to_a_connected_member() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    exec(
        &world.pool,
        r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version")
           SELECT $1, "projectId", 'checkout', 'checkout', 1 FROM "Incident" WHERE "_id" = $2"#,
        &[s(id()), s(world.incident)],
    )
    .await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, None);
    let load = |person: &str| {
        let payload = json!({
            "type": "block_suggestion",
            "team": { "id": SLACK_TEAM },
            "user": { "id": person },
            "action_id": "affectedResources",
            "value": "check"
        });
        format!(
            "payload={}",
            url::form_urlencoded::byte_serialize(payload.to_string().as_bytes())
                .collect::<String>()
        )
    };

    let offered = slack_post(
        &app,
        "/api/slack/options-load",
        &load(RESPONDER),
        "application/x-www-form-urlencoded",
    )
    .await?
    .json()?;
    assert_eq!(offered["options"][0]["text"]["text"], "checkout (Service)");

    let stranger = slack_post(
        &app,
        "/api/slack/options-load",
        &load(STRANGER),
        "application/x-www-form-urlencoded",
    )
    .await?
    .json()?;
    assert_eq!(stranger, json!({ "options": [] }));
    Ok(())
}

// ----------------------------------------------------------------------------
// Microsoft Teams
// ----------------------------------------------------------------------------

pub(crate) struct BotKeys {
    pub(crate) key_pair: RsaKeyPair,
    openid: FakeProvider,
    _jwks: FakeProvider,
}

impl BotKeys {
    /// What checks that a message is the Bot Framework's.
    pub(crate) fn verifier(&self) -> BotFrameworkTokenVerifier {
        BotFrameworkTokenVerifier::new(
            MicrosoftTeamsCloud::Commercial,
            BOT_APP_ID,
            Some(format!("{}/openid", self.openid.base_url)),
        )
    }
}

pub(crate) async fn bot_keys() -> Result<BotKeys, Box<dyn std::error::Error>> {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let jwks = json!({
        "keys": [{
            "kid": "bot-key-1",
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"]
        }]
    });
    let jwks = FakeProvider::start(StatusCode::OK, &jwks.to_string()).await?;
    let metadata = json!({ "jwks_uri": format!("{}/keys", jwks.base_url) });
    let openid = FakeProvider::start(StatusCode::OK, &metadata.to_string()).await?;
    Ok(BotKeys {
        key_pair,
        openid,
        _jwks: jwks,
    })
}

pub(crate) fn bot_token(key_pair: &RsaKeyPair) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "bot-key-1", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": BOT_APP_ID,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": "https://smba.trafficmanager.net/teams/"
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut signature,
    )?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature)
    ))
}

/// A press of a card's button in Microsoft Teams, by the account `person`.
async fn teams_press(
    app: &Router,
    keys: &BotKeys,
    person: &str,
    action_id: &str,
    value: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let data = json!({ "actionId": action_id, "actionValue": value });
    teams_press_of(app, keys, person, data).await
}

/// The same, of a button that carries `data`.
pub(crate) async fn teams_press_of(
    app: &Router,
    keys: &BotKeys,
    person: &str,
    data: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let activity = json!({
        "type": "invoke",
        "channelId": "msteams",
        "from": { "id": format!("29:{person}"), "aadObjectId": person },
        "conversation": { "id": "19:channel@thread.tacv2", "tenantId": TEAMS_TENANT },
        "value": { "action": { "data": data } }
    });
    let request = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .header(
            "authorization",
            format!("Bearer {}", bot_token(&keys.key_pair)?),
        )
        .body(Body::from(activity.to_string()))?;
    let reply = send(app, request).await?;
    assert_eq!(reply.status, StatusCode::OK);
    let card = reply.json()?;
    Ok(card["value"].to_string())
}

#[tokio::test]
async fn a_teams_button_acts_only_as_a_connected_member_who_may_act() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = app(&world, &slack, Some(keys.verifier()));
    let incident = world.incident.to_string();

    let stranger = teams_press(
        &app,
        &keys,
        "aad-stranger",
        "AcknowledgeIncident",
        &incident,
    )
    .await?;
    assert!(
        stranger.contains(
            "Please connect your Microsoft Teams account in OneUptime before performing actions."
        ),
        "{stranger}"
    );
    let viewer = teams_press(&app, &keys, VIEWER_TEAMS, "AcknowledgeIncident", &incident).await?;
    assert!(
        viewer.contains("You do not have permission to acknowledge this incident."),
        "{viewer}"
    );
    let playbook = teams_press(
        &app,
        &keys,
        RESPONDER_TEAMS,
        "RejectSecurityPlaybookStep",
        &json!({ "runId": Uuid::new_v4().to_string() }).to_string(),
    )
    .await?;
    // A value this installation did not sign decides nothing, whoever presses it.
    assert!(
        playbook.contains(
            "This button does not name an approval OneUptime can check, so nothing was done."
        ),
        "{playbook}"
    );
    assert_eq!(timeline(&world.pool, world.incident).await?, vec![]);

    let responder = teams_press(
        &app,
        &keys,
        RESPONDER_TEAMS,
        "AcknowledgeIncident",
        &incident,
    )
    .await?;
    assert!(
        responder.contains("✅ You acknowledged **Incident**."),
        "{responder}"
    );
    assert_eq!(
        timeline(&world.pool, world.incident).await?,
        vec![(world.acknowledged, Some(world.responder))]
    );
    // Notification Logs name the one whose press did something, and none of the others.
    let acknowledged: Pressed = (
        "User pressed button: acknowledge_incident".to_owned(),
        "MicrosoftTeams".to_owned(),
        Some("19:channel@thread.tacv2".to_owned()),
        Some(world.responder),
        json!({ "incidentId": incident }),
    );
    assert_eq!(pressed(&world.pool).await?, vec![acknowledged]);
    Ok(())
}

/// The router answering Microsoft Teams, with the Bot Framework's connector faked at
/// `connector`: what the bot posts in a conversation goes there, with [`TEAMS_BOT_TOKEN`].
fn teams_app(world: &World, keys: &BotKeys) -> Router {
    router(teams_state(world, keys))
}

pub(crate) fn teams_state(world: &World, keys: &BotKeys) -> NotificationRouterState {
    NotificationRouterState {
        bot_verifier: Some(Arc::new(keys.verifier())),
        teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        ))),
        teams_bot_token: Some(TEAMS_BOT_TOKEN.to_owned()),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(world.pool.clone(), Arc::clone(&world.service), None)
}

/// A press of a card's button as Teams sends an Adaptive Card's `Action.Submit`, recorded from
/// the Bot Framework: a message in the card's thread whose value holds the button's data and
/// what the card's inputs held, by the account `person`. Teams reads no answer from the
/// response: only from the bot's reply in the conversation.
async fn teams_submit(
    app: &Router,
    keys: &BotKeys,
    connector: &FakeProvider,
    person: &str,
    value: Value,
) -> TestResult {
    let id = Uuid::new_v4().simple().to_string();
    deliver_teams_submit(app, keys, connector, person, &id, value).await
}

/// Delivers the press under the message id `id`, which every message has its own of.
async fn deliver_teams_submit(
    app: &Router,
    keys: &BotKeys,
    connector: &FakeProvider,
    person: &str,
    id: &str,
    value: Value,
) -> TestResult {
    let activity = json!({
        "type": "message",
        "id": id,
        "timestamp": "2026-12-18T04:00:00.000Z",
        "localTimestamp": "2026-12-18T05:00:00.000+01:00",
        "serviceUrl": connector.base_url,
        "channelId": "msteams",
        "from": { "id": format!("29:{person}"), "name": "Responder", "aadObjectId": person },
        "conversation": {
            "isGroup": true,
            "conversationType": "channel",
            "tenantId": TEAMS_TENANT,
            "id": TEAMS_CONVERSATION
        },
        "recipient": { "id": format!("28:{BOT_APP_ID}"), "name": "OneUptime" },
        "entities": [{ "locale": "en-US", "country": "US", "platform": "Web", "type": "clientInfo" }],
        "channelData": {
            "channel": { "id": "19:incidents@thread.tacv2" },
            "team": { "id": "19:team@thread.tacv2" },
            "tenant": { "id": TEAMS_TENANT },
            "source": { "name": "message" },
            "legacy": { "replyToId": "1:bot-card" }
        },
        "replyToId": "1700000000000",
        "value": value,
        "locale": "en-US"
    });
    let request = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .header(
            "authorization",
            format!("Bearer {}", bot_token(&keys.key_pair)?),
        )
        .body(Body::from(activity.to_string()))?;
    let reply = send(app, request).await?;
    assert_eq!(reply.status, StatusCode::OK);
    Ok(())
}

/// The cards the bot posted in the conversation the card was pressed in, with its own token. A
/// card that was sent, and did what it asks, is taken away.
///
/// Channel messages whose `channelData.team` omits `aadGroupId` also trigger a best-effort
/// `GET /v3/teams/{teamId}` lookup (Node's `captureTeamFromBotActivity`, `#16013`) to backfill
/// `installedTeams` before replying; every request must carry the bot token and hit either that
/// exact lookup endpoint or the conversation reply endpoint.
fn teams_replies(connector: &FakeProvider) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let mut cards = Vec::new();
    let mut team_lookups = 0usize;
    for request in connector.requests() {
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {TEAMS_BOT_TOKEN}").as_str())
        );
        if request.method == "GET" {
            assert_eq!(request.path, "/v3/teams/19%3Ateam%40thread.tacv2");
            team_lookups += 1;
            continue;
        }
        if request.method == "DELETE" {
            assert_eq!(
                request.path,
                "/v3/conversations/19%3Aincidents%40thread.tacv2%3Bmessageid%3D1700000000000/activities/1700000000000"
            );
            continue;
        }
        assert_eq!(request.method, "POST");
        assert_eq!(
            request.path,
            "/v3/conversations/19%3Aincidents%40thread.tacv2%3Bmessageid%3D1700000000000/activities"
        );
        cards.push(request.json()?["attachments"][0]["content"].clone());
    }
    assert!(
        team_lookups >= 1,
        "expected channel submit without aadGroupId to attempt /v3/teams backfill"
    );
    Ok(cards)
}

#[tokio::test]
async fn a_teams_button_sent_as_a_message_is_pressed_and_answered_in_the_conversation() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let connector = FakeProvider::start(StatusCode::OK, r#"{"id":"1:reply"}"#).await?;
    let app = teams_app(&world, &keys);
    let press = |action_id: &str| json!({ "actionId": action_id, "actionValue": world.incident.to_string() });

    // Refused for a member who only reads, and nothing changes.
    teams_submit(
        &app,
        &keys,
        &connector,
        VIEWER_TEAMS,
        press("AcknowledgeIncident"),
    )
    .await?;
    assert_eq!(timeline(&world.pool, world.incident).await?, vec![]);

    // Done as the responder, and said where the button was pressed.
    teams_submit(
        &app,
        &keys,
        &connector,
        RESPONDER_TEAMS,
        press("AcknowledgeIncident"),
    )
    .await?;
    assert_eq!(
        timeline(&world.pool, world.incident).await?,
        vec![(world.acknowledged, Some(world.responder))]
    );
    let replies = teams_replies(&connector)?;
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert!(
        replies[0]
            .to_string()
            .contains("You do not have permission to acknowledge this incident."),
        "{}",
        replies[0]
    );
    assert!(
        replies[1]
            .to_string()
            .contains("✅ You acknowledged **Incident**."),
        "{}",
        replies[1]
    );

    // A message that names no action is no press: nothing is done for it.
    teams_submit(&app, &keys, &connector, RESPONDER_TEAMS, json!({})).await?;
    assert_eq!(timeline(&world.pool, world.incident).await?.len(), 1);
    Ok(())
}

/// How often the card that was sent was taken away.
fn cards_removed(connector: &FakeProvider) -> usize {
    let requests = connector.requests();
    let removed = requests.iter().filter(|request| request.method == "DELETE");
    removed.count()
}

#[tokio::test]
async fn a_teams_note_card_opens_only_for_a_member_who_could_save_it_and_saves_as_them(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let connector = FakeProvider::start(StatusCode::OK, r#"{"id":"1:reply"}"#).await?;
    let app = teams_app(&world, &keys);
    let incident = world.incident.to_string();

    // Add Note opens no card for whoever could not save the note.
    let add_note = json!({ "action": "ViewAddIncidentNote", "actionValue": incident });
    for person in [VIEWER_TEAMS, "aad-stranger"] {
        teams_submit(&app, &keys, &connector, person, add_note.clone()).await?;
    }
    let replies = teams_replies(&connector)?;
    assert_eq!(replies.len(), 2, "{replies:?}");
    for (reply, why) in replies.iter().zip([
        "You do not have permission to add a private note to this incident.",
        "Connect your Microsoft Teams account to add a note to this incident.",
    ]) {
        assert!(reply.to_string().contains(why), "{reply}");
        assert!(!reply.to_string().contains("Input.Text"), "{reply}");
    }

    // For the responder: the card that asks for the note, and sends it back for this incident,
    // whichever button that OneUptime ever wrote on an incident's card they press.
    let submits = json!({
        "action": "SubmitIncidentNote", "actionValue": incident,
    });
    for (reply, pressed) in [
        json!({ "action": "ViewAddIncidentNote", "actionValue": incident }),
        json!({ "actionId": "AddIncidentNote", "actionValue": incident }),
        json!({ "action": "AddIncidentNote", "actionValue": incident }),
    ]
    .into_iter()
    .enumerate()
    {
        teams_submit(&app, &keys, &connector, RESPONDER_TEAMS, pressed).await?;
        let replies = teams_replies(&connector)?;
        assert_eq!(replies.len(), 3 + reply, "{replies:?}");
        let card = &replies[2 + reply];
        assert_eq!(card["body"][0]["text"], "Add Note", "{card}");
        let inputs = card["body"].as_array().into_iter().flatten();
        let inputs: Vec<&Value> = inputs.filter_map(|element| element.get("id")).collect();
        assert_eq!(inputs, ["noteType", "note"], "{card}");
        let submit = &card["actions"][0];
        assert_eq!(submit["type"], "Action.Submit", "{card}");
        for (name, value) in submits.as_object().into_iter().flatten() {
            assert_eq!(submit["data"][name], *value, "{card}");
        }
    }
    assert!(notes(&world.pool, world.incident).await?.is_empty());

    // Its Submit, as Teams sends it: the card's data with what was picked and typed beside it.
    let submitted = |note: &str| {
        let mut data = submits.clone();
        data["noteType"] = json!("private");
        data["note"] = json!(note);
        data
    };
    for (person, note, answer, removed) in [
        (
            VIEWER_TEAMS,
            "I only read.",
            "You do not have permission to add a private note to this incident.",
            0,
        ),
        (
            RESPONDER_TEAMS,
            "   ",
            "Type a note, then press Submit again.",
            0,
        ),
        (
            RESPONDER_TEAMS,
            "Rolled back the deploy.",
            "📄 You added a private note to **Incident**.",
            1,
        ),
    ] {
        let before = teams_replies(&connector)?.len();
        teams_submit(&app, &keys, &connector, person, submitted(note)).await?;
        let replies = teams_replies(&connector)?;
        assert_eq!(replies.len(), before + 1, "{replies:?}");
        let reply = replies[before].to_string();
        assert!(reply.contains(answer), "{reply}");
        // The card stays until it did what it asks.
        assert_eq!(cards_removed(&connector), removed, "{note}");
    }
    assert_eq!(
        notes(&world.pool, world.incident).await?,
        vec![("Rolled back the deploy.".to_owned(), Some(world.responder))]
    );
    Ok(())
}

#[tokio::test]
async fn a_teams_form_delivered_twice_saves_one_note() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = world(pool).await?;
    let keys = bot_keys().await?;
    let connector = FakeProvider::start(StatusCode::OK, r#"{"id":"1:reply"}"#).await?;
    let app = teams_app(&world, &keys);
    let form = json!({
        "action": "SubmitIncidentNote",
        "actionValue": world.incident.to_string(),
        "noteType": "private",
        "note": "Rolled back the deploy."
    });
    for id in ["1700000000500", "1700000000500", "1700000000501"] {
        deliver_teams_submit(&app, &keys, &connector, RESPONDER_TEAMS, id, form.clone()).await?;
        let expected = if id == "1700000000501" { 2 } else { 1 };
        assert_eq!(notes(&world.pool, world.incident).await?.len(), expected);
        assert_eq!(teams_replies(&connector)?.len(), expected);
    }
    Ok(())
}

/// Issue #21679: Slack button presses (`POST /api/slack/interactive`) answer HTTP 200
/// immediately without waiting for slow or hanging Slack `response_url` / Web API calls,
/// and deliver the follow-up once Slack responds.
#[tokio::test]
async fn slack_button_press_answers_200_immediately_even_when_slack_hangs() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let world = world(pool).await?;
    // Move the incident to Acknowledged so pressing AcknowledgeIncident posts a response_url reply.
    exec(
        &world.pool,
        r#"UPDATE "Incident" SET "currentIncidentStateId" = $2 WHERE "_id" = $1"#,
        &[s(world.incident), s(world.acknowledged)],
    )
    .await?;

    let (arrived_tx, mut arrived_rx) = tokio::sync::watch::channel(false);
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);
    let seen = Arc::new(parking_lot::Mutex::new(Vec::<(String, Value)>::new()));
    let seen_srv = Arc::clone(&seen);
    let mock = Router::new().fallback(move |uri: axum::http::Uri, body: Bytes| {
        let arrived_tx = arrived_tx.clone();
        let mut release_rx = release_rx.clone();
        let seen = Arc::clone(&seen_srv);
        async move {
            let _ = arrived_tx.send(true);
            loop {
                let released = *release_rx.borrow_and_update();
                if released || release_rx.changed().await.is_err() {
                    break;
                }
            }
            let parsed = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
            seen.lock().push((uri.path().to_owned(), parsed));
            (StatusCode::OK, Json(json!({ "ok": true })))
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let dummy_slack = FakeProvider::start(StatusCode::OK, r#"{"ok":true}"#).await?;
    let app = router(NotificationRouterState {
        slack_client: Some(Arc::new(SlackClient::new(base_url.clone(), false))),
        ..state(&world, &dummy_slack, None)
    });

    let payload = json!({
        "type": "block_actions",
        "team": { "id": SLACK_TEAM },
        "user": { "id": RESPONDER },
        "channel": { "id": CHANNEL },
        "response_url": format!("{base_url}/answers"),
        "trigger_id": "trig-slow-21679",
        "actions": [{ "action_id": "AcknowledgeIncident", "value": world.incident.to_string() }]
    });
    let body = format!(
        "payload={}",
        url::form_urlencoded::byte_serialize(payload.to_string().as_bytes()).collect::<String>()
    );
    let started = std::time::Instant::now();
    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        slack_post(
            &app,
            "/api/slack/interactive",
            &body,
            "application/x-www-form-urlencoded",
        ),
    )
    .await
    .map_err(|_| "POST /api/slack/interactive timed out waiting on hanging Slack")??;
    assert_eq!(reply.status, StatusCode::OK);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "Slack interactive HTTP 200 must return immediately, took {:?}",
        started.elapsed()
    );
    // Wait until the background task actually hits the hanging Slack server, then confirm it has
    // not completed while the gate is still held.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let arrived = *arrived_rx.borrow_and_update();
            if arrived {
                return Ok::<(), &'static str>(());
            }
            if arrived_rx.changed().await.is_err() {
                return Err("mock server dropped before receiving response_url");
            }
        }
    })
    .await
    .map_err(|_| "background Slack action never called response_url")??;
    assert!(seen.lock().is_empty());

    // Release the gate and confirm the background reply arrives at response_url.
    let _ = release_tx.send(true);
    ou_notifications::router::finish_slack_background_actions().await;
    let recorded = seen.lock();
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].0, "/answers");
    assert_eq!(
        recorded[0].1["text"],
        json!("Incident is already acknowledged")
    );
    Ok(())
}
