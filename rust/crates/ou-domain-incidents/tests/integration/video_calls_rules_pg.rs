//! End-to-end live PostgreSQL + fake Slack/Zoom/Teams HTTP integration tests for
//! `VideoCallRuleExecutor` (`#15694`) and recorded Microsoft Teams call announcements (`#14888`).
//!
//! Covers:
//! - Incident created (`RecordCreatedFollowUp`): opens channels and posts Created card first, then
//!   starts matching Slack & Teams rules' video calls (Slack huddle in created channel, Zoom
//!   meeting deduplicated across Slack & Teams rules, Slack first), skipping non-matching severity
//!   rules, writing `WorkspaceNotificationLog` `StartVideoCall` `Success` and `VideoCallStarted`.
//! - Alert created (`RecordCreatedFollowUp`): resolves an existing Slack channel via
//!   `conversations.list` and starts its `SlackHuddle`.
//! - Incident moving into an ongoing state (`IncidentStateTimeline`): starts newly matching rule's
//!   call; moving to Resolved starts nothing.
//! - Incident updated (`Incident` update raising severity): starts newly matching rule's call once,
//!   without duplicating on later updates.
//! - A provider that does not answer keeps nobody waiting who acknowledges an incident or raises
//!   its severity: `RecordVideoCalls` starts the calls behind the answer.
//! - Rules that cannot be read for a moment: that job fails, and starts each call once when it is
//!   run again.
//! - Failure handling: broken Zoom connection logs `StartVideoCall` `Error` in
//!   `WorkspaceNotificationLog` and writes dashboard-only `VideoCallFailed` red feed entry in
//!   Node's exact wording without failing incident creation or posting `VideoCallFailed` to Slack.
//! - Recorded Microsoft Teams call announcement (`#14888`): calendar-backed Teams call announces
//!   recording & transcription; calendar-refused Teams call starts anyway and announces without
//!   claiming it is recorded.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::IntoResponse;
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{
    WorkspaceMessaging, WorkspaceMessagingRelay, TRIES_OF_OWED_POSTS,
};
use ou_db_pg::{
    find_table, CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UpdateBy,
};
use ou_domain_incidents::call_transcripts::CallTranscriptsRelay;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::video_calls::{
    VideoCallCreateHooks, VideoCallProviderEndpoints, ALERT_VIDEO_CALL_TABLE,
    INCIDENT_VIDEO_CALL_TABLE,
};
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::teams::TeamsAppCredentials;
use ou_workers::consumers::record_created_follow_up::{
    FollowUpHandlerKind, RecordCreatedFollowUpConsumer,
};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::queues::QueueName;
use ou_workers::PgQueueBackend;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::TcpListener;
use tokio::time::timeout;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TENANT: &str = "11111111-1111-4111-8111-111111111111";
const TEAM: &str = "22222222-2222-4222-8222-222222222222";

#[derive(Debug, Clone)]
struct RecordedCall {
    path: String,
    body: Value,
}

struct FakeOutside {
    calls: Vec<RecordedCall>,
    next_id: usize,
    /// Zoom takes a request and never answers it.
    is_zoom_silent: bool,
    zoom_status: u16,
    zoom_body: Value,
    teams_event_status: u16,
    teams_event_body: Value,
}

impl Default for FakeOutside {
    fn default() -> Self {
        Self {
            calls: Vec::new(),
            next_id: 0,
            is_zoom_silent: false,
            zoom_status: 201,
            zoom_body: json!({ "id": 77001, "join_url": "https://zoom.us/j/77001" }),
            teams_event_status: 201,
            teams_event_body: json!({
                "id": "teams-cal-ev-1",
                "onlineMeeting": {
                    "joinUrl": "https://teams.microsoft.com/l/meetup-join/cal-1",
                },
            }),
        }
    }
}

type SharedOutside = Arc<Mutex<FakeOutside>>;

fn parse_body(bytes: &Bytes) -> Value {
    if let Ok(v) = serde_json::from_slice::<Value>(bytes) {
        return v;
    }
    let map: Map<String, Value> = url::form_urlencoded::parse(bytes)
        .map(|(k, v)| (k.into_owned(), Value::String(v.into_owned())))
        .collect();
    Value::Object(map)
}

async fn fake_outside(
    State(state): State<SharedOutside>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> impl IntoResponse {
    let parsed = parse_body(&body);
    let is_silent = state.lock().is_zoom_silent && uri.path().starts_with("/zoom/");
    if is_silent {
        std::future::pending::<()>().await;
    }
    let mut st = state.lock();
    st.next_id += 1;
    let next = st.next_id;
    let path = uri.path().to_owned();
    st.calls.push(RecordedCall {
        path: path.clone(),
        body: parsed.clone(),
    });

    match (method.as_str(), path.as_str()) {
        ("POST", "/api/conversations.create") => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "channel": {
                    "id": format!("CNEW{next}"),
                    "name": parsed["name"].as_str().unwrap_or("incident"),
                }
            })),
        ),
        ("POST", "/api/conversations.list") => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "channels": [
                    { "id": "COPS99", "name": "alerts-ops" },
                ],
                "response_metadata": { "next_cursor": "" }
            })),
        ),
        ("POST", "/api/chat.postMessage") => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "channel": parsed["channel"],
                "ts": format!("{next}.1"),
            })),
        ),
        ("POST", p) if p.starts_with("/api/") => (StatusCode::OK, Json(json!({ "ok": true }))),
        ("POST", p) if p.starts_with("/zoom/users/") && p.ends_with("/meetings") => {
            let status = StatusCode::from_u16(st.zoom_status).unwrap_or(StatusCode::CREATED);
            (status, Json(st.zoom_body.clone()))
        }
        ("POST", p) if p.ends_with("/oauth2/v2.0/token") => (
            StatusCode::OK,
            Json(json!({ "access_token": "entra-tok", "expires_in": 3600 })),
        ),
        ("POST", p) if p.ends_with("/events") => {
            let status = StatusCode::from_u16(st.teams_event_status).unwrap_or(StatusCode::CREATED);
            (status, Json(st.teams_event_body.clone()))
        }
        ("GET", p) if p.ends_with("/onlineMeetings") => (
            StatusCode::OK,
            Json(json!({ "value": [{ "id": "teams-cal-meeting-1" }] })),
        ),
        ("PATCH", p) if p.contains("/onlineMeetings/") => {
            (StatusCode::OK, Json(json!({ "id": "teams-cal-meeting-1" })))
        }
        ("POST", p) if p.ends_with("/onlineMeetings") => (
            StatusCode::CREATED,
            Json(json!({
                "id": "teams-online-fallback-1",
                "joinWebUrl": "https://teams.microsoft.com/l/meetup-join/fallback-1",
            })),
        ),
        ("POST", p) if p.starts_with("/v1.0/teams/") && p.ends_with("/channels") => (
            StatusCode::OK,
            Json(json!({
                "id": format!("19:ch{next}@thread.tacv2"),
                "displayName": parsed["displayName"],
            })),
        ),
        ("POST", p) if p.starts_with("/v3/conversations/") => (
            StatusCode::OK,
            Json(json!({ "id": format!("activity-{next}") })),
        ),
        _ => (StatusCode::OK, Json(json!({}))),
    }
}

struct World {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    relay: WorkspaceMessagingRelay,
    outside: SharedOutside,
    base: String,
    project: Uuid,
    state_investigating: Uuid,
    state_acknowledged: Uuid,
    state_resolved: Uuid,
    sev1: Uuid,
    sev3: Uuid,
    alert_state_triggered: Uuid,
    alert_sev_high: Uuid,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgQueueBackend::new(pool.clone()).ensure_schema().await?;

        let outside = Arc::new(Mutex::new(FakeOutside::default()));
        let app = Router::new()
            .fallback(fake_outside)
            .with_state(Arc::clone(&outside));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let relay = WorkspaceMessagingRelay::new();
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default()
                .with_postgres(pool.clone())
                .with_workspace_messaging(relay.clone())
                .with_dashboard_url(DashboardUrl::new(true, "ou.test")),
        )?;
        let deps = IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_workspace_messaging(relay.clone())
            .with_dashboard_url(DashboardUrl::new(true, "ou.test"))
            .with_call_transcripts(CallTranscriptsRelay::default());
        register_model_hooks(&mut hooks, &deps)?;

        let endpoints = VideoCallProviderEndpoints {
            zoom_api_base_url: format!("{base}/zoom"),
            microsoft_sign_in_origin: base.clone(),
            microsoft_graph_origin: base.clone(),
            microsoft_teams_lookup_delay: Duration::from_millis(1),
            dashboard_url: DashboardUrl::new(true, "ou.test"),
            ..VideoCallProviderEndpoints::default()
        };
        for (table, is_incident) in [
            (INCIDENT_VIDEO_CALL_TABLE, true),
            (ALERT_VIDEO_CALL_TABLE, false),
        ] {
            hooks.register_additional(
                table,
                Arc::new(VideoCallCreateHooks::with_endpoints(
                    endpoints.clone(),
                    is_incident,
                )),
            )?;
        }

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                encryption_secret: "video-call-rules-test-secret".to_owned(),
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
                        .to_owned(),
                    )
                }));
        relay.fill(Arc::new(engine));

        let project = Uuid::new_v4();
        let state_investigating = Uuid::new_v4();
        let state_acknowledged = Uuid::new_v4();
        let state_resolved = Uuid::new_v4();
        let sev1 = Uuid::new_v4();
        let sev3 = Uuid::new_v4();
        let alert_state_triggered = Uuid::new_v4();
        let alert_sev_high = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(project)
        .bind(project.simple().to_string())
        .execute(&pool)
        .await?;

        for (order, (id, name, created, ack, resolved)) in [
            (state_investigating, "Investigating", true, false, false),
            (state_acknowledged, "Acknowledged", false, true, false),
            (state_resolved, "Resolved", false, false, true),
        ]
        .into_iter()
        .enumerate()
        {
            sqlx::query(
                r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                       "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES ($1, 1, $2, $3, $4, '#ef4444', $5, $6, $7, $8)"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(id.simple().to_string())
            .bind(order as i32)
            .bind(created)
            .bind(ack)
            .bind(resolved)
            .execute(&pool)
            .await?;
        }

        for (order, (id, name)) in [(sev1, "Sev1"), (sev3, "Sev3")].into_iter().enumerate() {
            sqlx::query(
                r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                       "color", "order")
                   VALUES ($1, 1, $2, $3, $4, '#ef4444', $5)"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(id.simple().to_string())
            .bind((order + 1) as i32)
            .execute(&pool)
            .await?;
        }

        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name",
                   "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, 'Triggered', '#ef4444', 0, TRUE, FALSE, FALSE)"#,
        )
        .bind(alert_state_triggered)
        .bind(project)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ($1, 1, $2, 'High', $3, '#ef4444', 1)"#,
        )
        .bind(alert_sev_high)
        .bind(project)
        .bind(alert_sev_high.simple().to_string())
        .execute(&pool)
        .await?;

        let world = Self {
            _db: db,
            pool,
            service,
            relay,
            outside,
            base,
            project,
            state_investigating,
            state_acknowledged,
            state_resolved,
            sev1,
            sev3,
            alert_state_triggered,
            alert_sev_high,
        };
        world.connect_slack().await?;
        world.connect_teams().await?;
        Ok(Some(world))
    }

    async fn create(&self, table_name: &str, data: Value) -> TestResult<Uuid> {
        let table = find_table(table_name).ok_or("missing table")?;
        let created = self
            .service
            .create_with(
                table,
                CreateBy::new(
                    data.as_object().cloned().unwrap_or_default(),
                    InteractionProps::root(),
                ),
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing _id")?;
        Ok(Uuid::parse_str(id)?)
    }

    async fn connect_slack(&self) -> TestResult {
        self.create(
            "WorkspaceProjectAuthToken",
            json!({
                "projectId": self.project,
                "workspaceType": "Slack",
                "authToken": "xoxb-test",
                "workspaceProjectId": "TACME",
                "miscData": { "teamId": "TACME", "botUserId": "UBOT" },
            }),
        )
        .await?;
        Ok(())
    }

    async fn connect_teams(&self) -> TestResult {
        self.create(
            "WorkspaceProjectAuthToken",
            json!({
                "projectId": self.project,
                "workspaceType": "MicrosoftTeams",
                "authToken": "graph-tok",
                "workspaceProjectId": TENANT,
                "miscData": {
                    "botId": "app-id",
                    "teamId": TEAM,
                    "installedTeams": {
                        TEAM: {
                            "graphTeamId": TEAM,
                            "teamsThreadId": "19:team@thread.tacv2",
                            "name": "Ops",
                            "serviceUrl": self.base,
                        }
                    }
                },
            }),
        )
        .await?;
        Ok(())
    }

    async fn create_zoom_oauth_connection(&self, name: &str) -> TestResult<Uuid> {
        let secrets = json!({
            "accessToken": "zoom-oauth-tok",
            "refreshToken": "zoom-refresh",
            "accessTokenExpiresAt": (Utc::now() + ChronoDuration::hours(1)).to_rfc3339(),
        });
        self.create(
            "VideoCallConnection",
            json!({
                "projectId": self.project,
                "name": name,
                "provider": "Zoom",
                "authMethod": "OAuth",
                "connectedAccount": "ops@acme.test",
                "connectedAccountId": format!("zoom-acct-{name}"),
                "config": {},
                "secrets": secrets.to_string(),
            }),
        )
        .await
    }

    async fn create_teams_oauth_connection(&self, name: &str) -> TestResult<Uuid> {
        let secrets = json!({
            "accessToken": "teams-oauth-tok",
            "refreshToken": "teams-refresh",
            "accessTokenExpiresAt": (Utc::now() + ChronoDuration::hours(1)).to_rfc3339(),
        });
        self.create(
            "VideoCallConnection",
            json!({
                "projectId": self.project,
                "name": name,
                "provider": "MicrosoftTeams",
                "authMethod": "OAuth",
                "connectedAccount": "ops@acme.test",
                "connectedAccountId": format!("ms-acct-{name}"),
                "config": { "lobbyBypass": "organization" },
                "secrets": secrets.to_string(),
            }),
        )
        .await
    }

    async fn create_rule(
        &self,
        name: &str,
        event_type: &str,
        workspace_type: &str,
        rule_json: Value,
    ) -> TestResult<Uuid> {
        self.create(
            "WorkspaceNotificationRule",
            json!({
                "projectId": self.project,
                "name": name,
                "eventType": event_type,
                "workspaceType": workspace_type,
                "notificationRule": rule_json,
            }),
        )
        .await
    }

    /// Runs the follow-up job of a new record, and then the one that starts its calls.
    async fn run_follow_up(&self, record_id: Uuid) -> TestResult {
        self.follow_up_created(record_id).await?;
        self.start_calls(record_id).await
    }

    /// Runs the follow-up job of a new record.
    async fn follow_up_created(&self, record_id: Uuid) -> TestResult {
        let payload: Value = sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "queue" = 'RecordCreatedFollowUp'
                 AND "payload"->>'jobName' = 'RecordCreatedFollowUp'
                 AND "payload"->'data'->>'recordId' ILIKE $1
               ORDER BY "id" DESC
               LIMIT 1"#,
        )
        .bind(record_id.to_string())
        .fetch_one(&self.pool)
        .await?;
        self.run_job(FollowUpHandlerKind::RecordCreated, payload)
            .await
    }

    /// Runs the one job that waits to start a record's calls.
    async fn start_calls(&self, record_id: Uuid) -> TestResult {
        let payload = self.take_job_of_calls(record_id).await?;
        self.run_job(FollowUpHandlerKind::RecordVideoCalls, payload)
            .await
    }

    /// Takes the one job that waits to start a record's calls out of the queue: what it is told.
    async fn take_job_of_calls(&self, record_id: Uuid) -> TestResult<Value> {
        let waiting: Vec<Value> = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = 'RecordCreatedFollowUp'
                 AND "payload"->>'jobName' = 'RecordVideoCalls'
                 AND "payload"->'data'->>'recordId' = $1
               RETURNING "payload""#,
        )
        .bind(record_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        let [payload] = <[Value; 1]>::try_from(waiting)
            .map_err(|waiting| format!("{} jobs wait to start calls", waiting.len()))?;
        Ok(payload)
    }

    async fn run_job(&self, kind: FollowUpHandlerKind, payload: Value) -> TestResult {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let deps = ExecutorDeps::new(self.pool.clone(), Arc::clone(&self.service), cache)
            .with_env(EnvSource::from_pairs([
                ("HOST", "ou.test"),
                ("HTTP_PROTOCOL", "https"),
            ]))
            .with_workspace_messaging(Arc::new(self.relay.clone()) as Arc<dyn WorkspaceMessaging>);
        let consumer = RecordCreatedFollowUpConsumer::new(deps, kind);
        consumer
            .run(WorkerJobContext::new(
                "RecordCreatedFollowUp",
                QueueName::RecordCreatedFollowUp,
                payload,
                JobDeadline::none(),
            ))
            .await
            .map_err(|e| format!("follow-up failed: {e}"))?;
        Ok(())
    }

    async fn incident_calls(
        &self,
        incident_id: Uuid,
    ) -> TestResult<Vec<(String, String, Option<Uuid>)>> {
        let rows = sqlx::query(
            r#"SELECT "provider", "joinUrl", "workspaceNotificationRuleId"
               FROM "IncidentVideoCall"
               WHERE "incidentId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(incident_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok((
                    r.try_get("provider")?,
                    r.try_get("joinUrl")?,
                    r.try_get("workspaceNotificationRuleId")?,
                ))
            })
            .collect()
    }

    async fn alert_calls(&self, alert_id: Uuid) -> TestResult<Vec<(String, String, Option<Uuid>)>> {
        let rows = sqlx::query(
            r#"SELECT "provider", "joinUrl", "workspaceNotificationRuleId"
               FROM "AlertVideoCall"
               WHERE "alertId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(alert_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok((
                    r.try_get("provider")?,
                    r.try_get("joinUrl")?,
                    r.try_get("workspaceNotificationRuleId")?,
                ))
            })
            .collect()
    }
}

#[tokio::test]
async fn notification_rules_start_calls_on_create_deduped_and_after_created_message() -> TestResult
{
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let zoom_sev1 = world.create_zoom_oauth_connection("Sev1 Zoom").await?;
    let zoom_sev3 = world.create_zoom_oauth_connection("Sev3 Zoom").await?;

    let rule_huddle = world
        .create_rule(
            "Sev1 Huddle",
            "Incident",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident Severity",
                    "conditionType": "Contains Any",
                    "value": [world.sev1.to_string()],
                }],
                "shouldCreateNewChannel": true,
                "newChannelTemplateName": "sev1-",
                "shouldStartVideoCall": true,
                "videoCallSource": "SlackHuddle",
            }),
        )
        .await?;

    let rule_slack_zoom = world
        .create_rule(
            "Sev1 Slack Zoom",
            "Incident",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident Severity",
                    "conditionType": "Contains Any",
                    "value": [world.sev1.to_string()],
                }],
                "shouldStartVideoCall": true,
                "videoCallSource": zoom_sev1.to_string(),
            }),
        )
        .await?;

    // Teams rule requests the SAME Zoom connection: Slack wins first, Teams duplicate is skipped.
    world
        .create_rule(
            "Sev1 Teams Zoom Duplicate",
            "Incident",
            "MicrosoftTeams",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident Severity",
                    "conditionType": "Contains Any",
                    "value": [world.sev1.to_string()],
                }],
                "shouldStartVideoCall": true,
                "videoCallSource": zoom_sev1.to_string(),
            }),
        )
        .await?;

    // Non-matching Sev3 rule: must NOT start a call for a Sev1 incident.
    world
        .create_rule(
            "Sev3 Only",
            "Incident",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident Severity",
                    "conditionType": "Contains Any",
                    "value": [world.sev3.to_string()],
                }],
                "shouldStartVideoCall": true,
                "videoCallSource": zoom_sev3.to_string(),
            }),
        )
        .await?;

    let incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "Payments outage",
                "incidentSeverityId": world.sev1,
                "currentIncidentStateId": world.state_investigating,
            }),
        )
        .await?;
    world.run_follow_up(incident).await?;

    let calls = world.incident_calls(incident).await?;
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0].0, "SlackHuddle");
    assert!(calls[0]
        .1
        .starts_with("https://app.slack.com/huddle/TACME/CNEW"));
    assert_eq!(calls[0].2, Some(rule_huddle));
    assert_eq!(calls[1].0, "Zoom");
    assert_eq!(calls[1].1, "https://zoom.us/j/77001");
    assert_eq!(calls[1].2, Some(rule_slack_zoom));

    // Ordering check: channel creation and Created card posted BEFORE Zoom meeting creation.
    let outside_calls = world.outside.lock().calls.clone();
    let create_ch_idx = outside_calls
        .iter()
        .position(|c| c.path == "/api/conversations.create")
        .ok_or("no conversations.create")?;
    let created_card_idx = outside_calls
        .iter()
        .position(|c| {
            c.path == "/api/chat.postMessage" && c.body.to_string().contains("Payments outage")
        })
        .ok_or("no Created card post")?;
    let zoom_idx = outside_calls
        .iter()
        .position(|c| c.path.starts_with("/zoom/users/"))
        .ok_or("no zoom call")?;
    assert!(
        create_ch_idx < created_card_idx && created_card_idx < zoom_idx,
        "expected create_channel ({create_ch_idx}) < created_card ({created_card_idx}) < zoom ({zoom_idx})"
    );

    // Notification logs recorded both started calls.
    let logs: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "WorkspaceNotificationLog"
           WHERE "incidentId" = $1 AND "actionType" = 'StartVideoCall'
           ORDER BY "createdAt" ASC"#,
    )
    .bind(incident)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(logs.len(), 2, "{logs:?}");
    assert!(logs
        .iter()
        .all(|(s, m)| s == "Success" && m.starts_with("Video call started: https://")));

    // Alert rule posting to an existing Slack channel starts its huddle in that channel.
    let alert_rule = world
        .create_rule(
            "Ops Alert Huddle",
            "Alert",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [],
                "shouldPostToExistingChannel": true,
                "existingChannelNames": "#alerts-ops",
                "shouldStartVideoCall": true,
                "videoCallSource": "SlackHuddle",
            }),
        )
        .await?;
    let alert = world
        .create(
            "Alert",
            json!({
                "projectId": world.project,
                "title": "CPU pegged",
                "alertSeverityId": world.alert_sev_high,
                "currentAlertStateId": world.alert_state_triggered,
            }),
        )
        .await?;
    world.run_follow_up(alert).await?;
    let alert_calls = world.alert_calls(alert).await?;
    assert_eq!(
        alert_calls,
        vec![(
            "SlackHuddle".to_owned(),
            "https://app.slack.com/huddle/TACME/COPS99".to_owned(),
            Some(alert_rule),
        )]
    );
    Ok(())
}

#[tokio::test]
async fn notification_rules_start_calls_on_ongoing_state_transition_and_severity_raise_and_report_failures(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let zoom_ack = world.create_zoom_oauth_connection("Ack Zoom").await?;
    let zoom_sev1 = world.create_zoom_oauth_connection("Sev1 Zoom").await?;
    let zoom_resolved = world.create_zoom_oauth_connection("Resolved Zoom").await?;

    let ack_rule = world
        .create_rule(
            "Ack War Room",
            "Incident",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident State",
                    "conditionType": "Contains Any",
                    "value": [world.state_acknowledged.to_string()],
                }],
                "shouldStartVideoCall": true,
                "videoCallSource": zoom_ack.to_string(),
            }),
        )
        .await?;

    let sev1_rule = world
        .create_rule(
            "Sev1 War Room",
            "Incident",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident Severity",
                    "conditionType": "Contains Any",
                    "value": [world.sev1.to_string()],
                }],
                "shouldStartVideoCall": true,
                "videoCallSource": zoom_sev1.to_string(),
            }),
        )
        .await?;

    // Rule conditioned on Resolved state must never start a call because incident is no longer ongoing.
    world
        .create_rule(
            "Resolved No Call",
            "Incident",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "Incident State",
                    "conditionType": "Contains Any",
                    "value": [world.state_resolved.to_string()],
                }],
                "shouldStartVideoCall": true,
                "videoCallSource": zoom_resolved.to_string(),
            }),
        )
        .await?;

    // Start as Sev3 in Investigating -> 0 calls.
    let incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "Slow queries",
                "incidentSeverityId": world.sev3,
                "currentIncidentStateId": world.state_investigating,
            }),
        )
        .await?;
    world.run_follow_up(incident).await?;
    assert!(world.incident_calls(incident).await?.is_empty());

    // Transition to Acknowledged (ongoing state) -> starts Ack Zoom call.
    world
        .create(
            "IncidentStateTimeline",
            json!({
                "projectId": world.project,
                "incidentId": incident,
                "incidentStateId": world.state_acknowledged,
            }),
        )
        .await?;
    world.start_calls(incident).await?;
    let calls = world.incident_calls(incident).await?;
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].2, Some(ack_rule));

    // Raise severity to Sev1 via Incident update -> starts Sev1 Zoom call (without duplicating Ack Zoom).
    let inc_table = find_table("Incident").ok_or("missing Incident")?;
    let mut query = Map::new();
    query.insert("_id".to_owned(), json!(incident));
    let mut data = Map::new();
    data.insert("incidentSeverityId".to_owned(), json!(world.sev1));
    let mut props = InteractionProps::root();
    props.tenant_id = Some(world.project.to_string());
    world
        .service
        .update_by(inc_table, UpdateBy::new(query.clone(), data, props.clone()))
        .await?;
    world.start_calls(incident).await?;
    let calls = world.incident_calls(incident).await?;
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[1].2, Some(sev1_rule));

    // Another title update does not duplicate existing calls.
    let mut title_data = Map::new();
    title_data.insert("title".to_owned(), json!("Slow queries everywhere"));
    world
        .service
        .update_by(inc_table, UpdateBy::new(query, title_data, props))
        .await?;
    world.start_calls(incident).await?;
    assert_eq!(world.incident_calls(incident).await?.len(), 2);

    // Transition to Resolved -> Resolved rule must NOT start a call.
    world
        .create(
            "IncidentStateTimeline",
            json!({
                "projectId": world.project,
                "incidentId": incident,
                "incidentStateId": world.state_resolved,
            }),
        )
        .await?;
    assert!(world.start_calls(incident).await.is_err());
    assert_eq!(world.incident_calls(incident).await?.len(), 2);

    // Broken Zoom connection on new Sev1 incident -> logs Error and writes dashboard-only VideoCallFailed feed entry.
    {
        let mut st = world.outside.lock();
        st.calls.clear();
        st.zoom_status = 403;
        st.zoom_body =
            json!({ "code": 4711, "message": "Invalid access token, does not contain scopes" });
    }
    let broken_inc = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "API error spike",
                "incidentSeverityId": world.sev1,
                "currentIncidentStateId": world.state_investigating,
            }),
        )
        .await?;
    world.run_follow_up(broken_inc).await?;

    let err_logs: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "WorkspaceNotificationLog"
           WHERE "incidentId" = $1 AND "actionType" = 'StartVideoCall'"#,
    )
    .bind(broken_inc)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(err_logs.len(), 1, "{err_logs:?}");
    assert_eq!(err_logs[0].0, "Error");
    assert!(
        err_logs[0].1.contains("meeting:write:meeting"),
        "{}",
        err_logs[0].1
    );

    let failed_feeds: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'VideoCallFailed'"#,
    )
    .bind(broken_inc)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(failed_feeds.len(), 1, "{failed_feeds:?}");
    assert_eq!(failed_feeds[0].1, "#ef4444");
    assert!(
        failed_feeds[0].0.starts_with(
            "⚠️ The video call the **Sev1 War Room** workspace notification rule asks for could not be started. Start one from this incident's page instead."
        ),
        "{}",
        failed_feeds[0].0
    );
    // Dashboard-only: VideoCallFailed must never be posted to Slack channels.
    assert!(
        !world
            .outside
            .lock()
            .calls
            .iter()
            .any(|c| c.path == "/api/chat.postMessage"
                && c.body.to_string().contains("could not be started")),
        "VideoCallFailed must stay in the dashboard feed only"
    );
    Ok(())
}

/// Whoever acknowledges an incident, or raises the severity of two at once, has their answer while
/// Zoom gives none, and both incidents page. Behind it each has its call, once for all rules.
#[tokio::test]
async fn nobody_waits_for_a_provider_that_does_not_answer() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let zoom = world.create_zoom_oauth_connection("War Room").await?;
    for (asked, value) in [
        ("Incident State", world.state_acknowledged),
        ("Incident Severity", world.sev1),
    ] {
        world
            .create_rule(
                asked,
                "Incident",
                "Slack",
                json!({
                    "filterCondition": "All",
                    "filters": [{
                        "checkOn": asked,
                        "conditionType": "Contains Any",
                        "value": [value.to_string()],
                    }],
                    "shouldStartVideoCall": true,
                    "videoCallSource": zoom.to_string(),
                }),
            )
            .await?;
    }
    let (project, sev1) = (world.project, world.sev1);
    let (policy, rule) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::raw_sql(AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{policy}', 1, '{project}', 'Payments', 'payments');
           INSERT INTO "IncidentOnCallRule"
               ("_id", "version", "projectId", "name", "isEnabled", "pageAs", "whenToPage")
           VALUES ('{rule}', 1, '{project}', 'Sev1', true, 'Responders', 'Right Away');
           INSERT INTO "IncidentOnCallRuleIncidentSeverity" ("incidentOnCallRuleId", "incidentSeverityId")
           VALUES ('{rule}', '{sev1}');
           INSERT INTO "IncidentOnCallRuleOnCallDutyPolicy" ("incidentOnCallRuleId", "onCallDutyPolicyId")
           VALUES ('{rule}', '{policy}');"#
    )))
    .execute(&world.pool)
    .await?;
    let mut incidents = Vec::new();
    for title in ["Checkout down", "Sign-in down"] {
        let incident = json!({
            "projectId": project,
            "title": title,
            "incidentSeverityId": world.sev3,
            "currentIncidentStateId": world.state_investigating,
        });
        let incident = world.create("Incident", incident).await?;
        world.run_follow_up(incident).await?;
        incidents.push(incident);
    }
    world.outside.lock().is_zoom_silent = true;

    // Zoom has fifteen seconds for its answer.
    let soon = Duration::from_secs(10);
    let line = json!({
        "projectId": project,
        "incidentId": incidents[0],
        "incidentStateId": world.state_acknowledged,
    });
    timeout(soon, world.create("IncidentStateTimeline", line)).await??;
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project.to_string());
    let both = Map::from_iter([("projectId".to_owned(), json!(project))]);
    let raised = Map::from_iter([("incidentSeverityId".to_owned(), json!(sev1))]);
    let table = find_table("Incident").ok_or("missing Incident")?;
    let raised = UpdateBy::new(both, raised, props);
    timeout(soon, world.service.update_by(table, raised)).await??;
    let paged: i64 = sqlx::query_scalar(
        r#"SELECT count(DISTINCT "triggeredByIncidentId") FROM "OnCallDutyPolicyExecutionLog""#,
    )
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(paged, 2);

    world.outside.lock().is_zoom_silent = false;
    for incident in incidents {
        assert!(world.incident_calls(incident).await?.is_empty());
        world.start_calls(incident).await?;
        assert_eq!(world.incident_calls(incident).await?.len(), 1);
    }
    Ok(())
}

/// The follow-up job of a new incident leaves its call to a job of its own. While the project's
/// rules cannot be read, that one starts none and fails, to be run again. Then the call starts, and
/// another run starts no second one.
#[tokio::test]
async fn a_call_starts_once_when_its_rule_can_be_read_again() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let zoom = world.create_zoom_oauth_connection("War Room").await?;
    let rule = json!({
        "filterCondition": "All",
        "filters": [],
        "shouldStartVideoCall": true,
        "videoCallSource": zoom.to_string(),
    });
    let rule = world
        .create_rule("Every incident", "Incident", "Slack", rule)
        .await?;
    let incident = json!({
        "projectId": world.project,
        "title": "Checkout down",
        "incidentSeverityId": world.sev1,
        "currentIncidentStateId": world.state_investigating,
    });
    let incident = world.create("Incident", incident).await?;
    world.follow_up_created(incident).await?;
    assert!(world.incident_calls(incident).await?.is_empty());
    let tries: i32 = sqlx::query_scalar(
        r#"SELECT "max_attempts" FROM "ou_jobs" WHERE "payload"->>'jobName' = 'RecordVideoCalls'"#,
    )
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(tries, TRIES_OF_OWED_POSTS);

    let job = world.take_job_of_calls(incident).await?;
    let start = || world.run_job(FollowUpHandlerKind::RecordVideoCalls, job.clone());
    let rename =
        |from: &str, to: &str| AssertSqlSafe(format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#));
    let (rules, away) = ("WorkspaceNotificationRule", "RulesOutOfReach");
    sqlx::query(rename(rules, away))
        .execute(&world.pool)
        .await?;
    let unread = start().await.map_err(|error| error.to_string());
    assert!(
        unread
            .as_ref()
            .is_err_and(|error| error.contains("notification rules")),
        "{unread:?}"
    );
    assert!(world.incident_calls(incident).await?.is_empty());
    sqlx::query(rename(away, rules))
        .execute(&world.pool)
        .await?;
    for _ in 0..2 {
        start().await?;
        let calls = world.incident_calls(incident).await?;
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].2, Some(rule));
    }
    Ok(())
}

#[tokio::test]
async fn recorded_teams_call_announces_recording_and_calendar_refusal_announces_without_it(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    sqlx::query(AssertSqlSafe(format!(
        r#"UPDATE "Project" SET "recordAndTranscribeIncidentCalls" = TRUE WHERE "_id" = '{}'"#,
        world.project
    )))
    .execute(&world.pool)
    .await?;

    let teams_conn = world.create_teams_oauth_connection("Teams Ops").await?;
    let incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "Auth outage",
                "incidentSeverityId": world.sev1,
                "currentIncidentStateId": world.state_investigating,
            }),
        )
        .await?;

    // 1. Calendar event succeeds -> call waits for transcript and feed says Teams records & transcribes.
    let recorded_id = world
        .create(
            INCIDENT_VIDEO_CALL_TABLE,
            json!({
                "projectId": world.project,
                "incidentId": incident,
                "videoCallConnectionId": teams_conn,
            }),
        )
        .await?;
    let (cal_id, fetch_status): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "externalCalendarEventId", "transcriptFetchStatus"
           FROM "IncidentVideoCall" WHERE "_id" = $1"#,
    )
    .bind(recorded_id)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(cal_id.as_deref(), Some("teams-cal-ev-1"));
    assert_eq!(fetch_status.as_deref(), Some("Waiting"));

    let feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'VideoCallStarted'
           ORDER BY "createdAt" ASC"#,
    )
    .bind(incident)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(feeds.len(), 1);
    assert!(
        feeds[0].contains("⏺️ Microsoft Teams records and transcribes this call. OneUptime adds its transcript to the incident once the call is over."),
        "{}",
        feeds[0]
    );

    // 2. Calendar refuses with 403 -> call still starts, Stopped / PermissionMissing, feed omits recording notice.
    {
        let mut st = world.outside.lock();
        st.teams_event_status = 403;
        st.teams_event_body = json!({ "error": { "message": "Forbidden" } });
    }
    let fallback_id = world
        .create(
            INCIDENT_VIDEO_CALL_TABLE,
            json!({
                "projectId": world.project,
                "incidentId": incident,
                "videoCallConnectionId": teams_conn,
            }),
        )
        .await?;
    let (cal_id, fetch_status, fetch_reason): (Option<String>, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "externalCalendarEventId", "transcriptFetchStatus", "transcriptFetchReason"
               FROM "IncidentVideoCall" WHERE "_id" = $1"#,
        )
        .bind(fallback_id)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(cal_id, None);
    assert_eq!(fetch_status.as_deref(), Some("Stopped"));
    assert_eq!(fetch_reason.as_deref(), Some("PermissionMissing"));

    let feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'VideoCallStarted'
           ORDER BY "createdAt" ASC"#,
    )
    .bind(incident)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(feeds.len(), 2);
    assert!(
        !feeds[1].contains("records and transcribes this call"),
        "unrecorded fallback must not claim recording: {}",
        feeds[1]
    );
    Ok(())
}
