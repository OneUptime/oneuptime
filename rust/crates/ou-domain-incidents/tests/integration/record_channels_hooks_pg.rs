//! An incident's Slack and Microsoft Teams channels (#14853), over a real PostgreSQL holding the
//! Node release's schema (`OU_TEST_PG_URL`; skipped without it) and a local fake that answers as
//! Slack and Microsoft Teams do. The incident is created and changed through the service every
//! write of the Dashboard and the API runs through, and its follow-up job runs as the worker runs
//! it: the requests the workspaces are sent are what Node's `WorkspaceNotificationRuleService`
//! sent - the channel its rule opens, its "Created" card first and what was said of it meanwhile
//! after it, its owner invited, each change posted, and the channel archived once it is resolved.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::state_moves_pg::{fail_next, has_failed};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::metadata::find_table;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::props::{PermissionScope, PlanType, UserPermission, UserTenantAccessPermission};
use ou_db_pg::workspace_messaging::{
    record_created_follow_up_key, ChannelMembersNotAdded, OnCallRunReader, PlaybookApproval,
    PlaybookApprovalRendered, WorkspaceAccount, WorkspaceChannelNameSource,
    WorkspaceChannelsCreated, WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage,
    WorkspaceMessageBlocks, WorkspaceMessagesOfMany, WorkspaceMessaging, WorkspaceMessagingRelay,
    WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel, WorkspaceType,
    RECORD_FOLLOW_UP_QUEUE,
};
use ou_db_pg::SqlxPgExecutor;
use ou_db_pg::{CreateBy, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig};
use ou_domain_core::monitor_status_hooks::register_monitor_status_hooks;
use ou_domain_incidents::call_transcripts::providers::TranscriptProviders;
use ou_domain_incidents::call_transcripts::{
    CallTranscriptParts, CallTranscripts, CallTranscriptsRelay, ConnectionToken, ConnectionTokens,
    TokenError,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::record_on_call::FollowUpPaging;
use ou_domain_incidents::state::{NotificationDispatcher, ReferenceAiDraftProvider};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::record_follow_up::{hold, let_go};
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, took};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::video_calls::{
    VideoCallCreateHooks, VideoCallProviderEndpoints, ALERT_VIDEO_CALL_TABLE,
    INCIDENT_VIDEO_CALL_TABLE,
};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use ou_workers::consumers::record_created_follow_up::{
    FollowUpHandlerKind, RecordCreatedFollowUpConsumer,
};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::monitor_status_follow_up::{
    follow_up_status_changes, MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
};
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, PgQueueBackend};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The stack these tests run on: 2 MiB, a quarter of a server thread's (8 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(test())
        })?
        .join();
    joined.map_err(|_| "the test's thread panicked")?
}

const TENANT: &str = "11111111-2222-4333-8444-555555555555";
const TEAM: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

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
    next: u32,
    hang_post_message: bool,
}

type Shared = Arc<Mutex<Workspaces>>;

/// Answers as Slack's Web API and Microsoft Graph and the Bot Framework do.
async fn answer(State(shared): State<Shared>, method: Method, uri: Uri, body: Bytes) -> Response {
    let path = uri.path().replace("%3A", ":").replace("%40", "@");
    let body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(key, value)| (key.to_string(), json!(value)))
                .collect(),
        )
    });
    let (next, hang) = {
        let mut state = shared.lock();
        state.calls.push(Call {
            method: method.to_string(),
            path: path.clone(),
            body: body.clone(),
        });
        state.next += 1;
        (
            state.next,
            state.hang_post_message && path == "/api/chat.postMessage",
        )
    };
    if hang {
        std::future::pending::<()>().await;
    }
    let ok = |answer: Value| Json(answer).into_response();
    match (method.as_str(), path.as_str()) {
        ("POST", "/api/conversations.create") => {
            ok(json!({ "ok": true, "channel": { "id": format!("C{next}"), "name": body["name"] } }))
        }
        ("POST", "/api/conversations.info") => ok(json!({ "ok": true, "channel": {
            "id": body["channel"], "name": "incident-1", "topic": { "value": "", "creator": "" },
        } })),
        ("POST", "/api/conversations.members") => ok(json!({ "ok": true, "members": ["U_BOT"] })),
        ("POST", "/api/users.lookupByEmail") => {
            ok(json!({ "ok": false, "error": "users_not_found" }))
        }
        ("POST", "/api/chat.postMessage") => {
            ok(json!({ "ok": true, "channel": body["channel"], "ts": format!("{next}.1") }))
        }
        ("POST", slack) if slack.starts_with("/api/") => ok(json!({ "ok": true })),
        ("POST", meeting)
            if meeting.starts_with("/zoom/users/") && meeting.ends_with("/meetings") =>
        {
            ok(json!({ "id": 812, "join_url": "https://zoom.us/j/812" }))
        }
        ("POST", token) if token.ends_with("/oauth2/v2.0/token") => {
            ok(json!({ "access_token": "fresh", "expires_in": 3599 }))
        }
        ("POST", create) if create.starts_with("/v1.0/teams/") && create.ends_with("/channels") => {
            ok(
                json!({ "id": format!("19:channel{next}@thread.tacv2"), "displayName": body["displayName"] }),
            )
        }
        ("GET", channel) if channel.contains("/channels/19:") => {
            ok(json!({ "displayName": "incident-1", "membershipType": "standard" }))
        }
        ("GET", roster) if roster.ends_with("/pagedmembers") => ok(json!({ "members": [] })),
        ("POST", activity) if activity.starts_with("/v3/conversations/") => {
            ok(json!({ "id": format!("activity-{next}") }))
        }
        _ => ok(json!({})),
    }
}

// ------------------------------------------------------------- the project

/// The video call sign-ins: none here, as no transcript is asked for.
struct NoSignIns;

#[async_trait]
impl ConnectionTokens for NoSignIns {
    async fn token(&self, _connection_id: Uuid) -> Result<ConnectionToken, TokenError> {
        Err(TokenError::Refused("No sign-ins here.".to_string()))
    }
}

#[derive(Debug, Clone)]
struct InviteTrackingRelay {
    inner: WorkspaceMessagingRelay,
    invites_completed: Arc<AtomicUsize>,
}

#[async_trait]
impl WorkspaceMessaging for InviteTrackingRelay {
    async fn open_record_channels(
        &self,
        record: &WorkspaceRecord,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated {
        self.inner
            .open_record_channels(record, name, is_private)
            .await
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        self.inner
            .open_channels_for_rules_that_now_match(record)
            .await
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        self.inner.note_members_not_added(record, members).await;
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.inner.post_message(message).await
    }

    async fn post_message_soon(&self, message: &WorkspaceMessage) {
        self.inner.post_message_soon(message).await;
    }

    async fn post_held_messages(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.inner.post_held_messages(record).await
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.inner.post_messages_together(messages).await;
    }

    async fn connected_workspaces(&self, project_id: &str) -> Vec<WorkspaceType> {
        self.inner.connected_workspaces(project_id).await
    }

    async fn account_in_workspace(
        &self,
        project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        self.inner
            .account_in_workspace(project_id, user_id, workspace_type)
            .await
    }

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.inner.invite_users(record, user_ids, reason).await;
        self.invites_completed.fetch_add(1, Ordering::SeqCst);
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        self.inner.invite_teams(record, team_ids).await;
    }

    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str) {
        self.inner.archive_record_channels(record, markdown).await;
    }

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.inner.refresh_channel_topic(record).await;
    }

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        self.inner.refresh_announcement_card(record).await;
    }

    async fn draw_on_call_run(
        &self,
        project_id: &str,
        run_id: &str,
        reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        self.inner
            .draw_on_call_run(project_id, run_id, reader)
            .await
    }

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        self.inner.post_playbook_approval(approval).await
    }

    async fn render_playbook_approval(
        &self,
        approval: &PlaybookApproval,
        languages: &[&str],
    ) -> Option<PlaybookApprovalRendered> {
        self.inner
            .render_playbook_approval(approval, languages)
            .await
    }

    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str) {
        self.inner
            .refresh_playbook_approvals(project_id, run_id)
            .await;
    }

    async fn start_video_calls_for_record(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.inner.start_video_calls_for_record(record).await
    }

    async fn refresh_kept_message_blocks(
        &self,
        project_id: &str,
        message_key: &str,
        blocks: &[WorkspaceMessageBlocks],
    ) {
        self.inner
            .refresh_kept_message_blocks(project_id, message_key, blocks)
            .await;
    }
}

struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    relay: WorkspaceMessagingRelay,
    invites_completed: Arc<AtomicUsize>,
    workspaces: Shared,
    base: String,
    project: Uuid,
    /// The states of the project's incidents, by name.
    states: [(&'static str, Uuid); 3],
    severity: Uuid,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        Self::build(false).await
    }

    /// A project whose monitors' statuses are changed through their hooks, as the app registers
    /// them (`ou_domain_core::monitor_status_hooks`).
    async fn with_monitor_status_hooks() -> TestResult<Option<Self>> {
        Self::build(true).await
    }

    async fn build(monitor_status_hooks: bool) -> TestResult<Option<Self>> {
        Self::build_with_gate(monitor_status_hooks, None).await
    }

    async fn build_with_gate(
        monitor_status_hooks: bool,
        pause_posts: Option<Arc<Mutex<Option<tokio::sync::watch::Receiver<bool>>>>>,
    ) -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgQueueBackend::new(pool.clone()).ensure_schema().await?;
        let workspaces = Shared::default();
        let app = if let Some(pause_slot) = pause_posts {
            let shared = Arc::clone(&workspaces);
            Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| {
                let shared = Arc::clone(&shared);
                let pause_slot = Arc::clone(&pause_slot);
                async move {
                    if method == Method::POST && uri.path() == "/api/chat.postMessage" {
                        let gate = pause_slot.lock().clone();
                        if let Some(mut rx) = gate {
                            loop {
                                let released = *rx.borrow_and_update();
                                if released || rx.changed().await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    answer(State(shared), method, uri, body).await
                }
            })
        } else {
            Router::new()
                .fallback(answer)
                .with_state(Arc::clone(&workspaces))
        };
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // The hooks tell the engine through the relay, as the app wires them.
        let relay = WorkspaceMessagingRelay::new();
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default()
                .with_postgres(pool.clone())
                .with_workspace_messaging(relay.clone())
                .with_dashboard_url(DashboardUrl::new(true, "ou.test")),
        )?;
        // A deleted call takes back through these what was posted of its transcript.
        let transcripts = CallTranscriptsRelay::default();
        let deps = IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_workspace_messaging(relay.clone())
            .with_dashboard_url(DashboardUrl::new(true, "ou.test"))
            .with_call_transcripts(transcripts.clone());
        register_model_hooks(&mut hooks, &deps)?;
        // The calls' own hooks start their meetings at the fake Zoom, as the app registers them
        // (`ou_notifications::model_hooks`), after these.
        let endpoints = VideoCallProviderEndpoints {
            zoom_api_base_url: format!("{base}/zoom"),
            ..VideoCallProviderEndpoints::default()
        };
        for (table, is_incident) in [
            (INCIDENT_VIDEO_CALL_TABLE, true),
            (ALERT_VIDEO_CALL_TABLE, false),
        ] {
            let calls = VideoCallCreateHooks::with_endpoints(endpoints.clone(), is_incident);
            hooks.register_additional(table, Arc::new(calls))?;
        }
        if monitor_status_hooks {
            register_monitor_status_hooks(
                &mut hooks,
                Arc::new(LocalCacheBackend::new(1_000)),
                DashboardUrl::new(true, "ou.test"),
            )?;
        }
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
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
        relay.fill(Arc::new(engine) as Arc<dyn WorkspaceMessaging>);
        let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
            .with_slack_client(SlackClient::new(format!("{base}/api"), false));
        let parts = CallTranscriptParts {
            ai: Arc::new(ReferenceAiDraftProvider),
            tokens: Arc::new(NoSignIns),
            providers: TranscriptProviders::at(&base),
            messaging: Arc::new(relay.clone()),
            posts,
        };
        transcripts.fill(CallTranscripts::new(
            pool.clone(),
            Arc::clone(&service),
            parts,
        ));

        let project = Uuid::new_v4();
        let states = ["Identified", "Acknowledged", "Resolved"].map(|name| (name, Uuid::new_v4()));
        let world = Self {
            _database: database,
            pool,
            service,
            relay,
            invites_completed: Arc::new(AtomicUsize::new(0)),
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

    async fn create(&self, table: &str, row: Value, misc: Value) -> TestResult<String> {
        let table = find_table(table).ok_or("no such table")?;
        let mut create_by = CreateBy::new(
            row.as_object().cloned().unwrap_or_default(),
            InteractionProps::root(),
        );
        create_by.misc_data_props = misc.as_object().cloned().unwrap_or_default();
        let created = self.service.create_with(table, create_by).await?;
        Ok(created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no id")?
            .to_string())
    }

    async fn connect(&self, workspace: &str) -> TestResult {
        let (token, project_id, misc_data) = match workspace {
            "Slack" => ("xoxb", "T_ACME", json!({ "botUserId": "U_BOT" })),
            _ => (
                "graph",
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
        };
        self.create(
            "WorkspaceProjectAuthToken",
            json!({
                "projectId": self.project, "workspaceType": workspace, "authToken": token,
                "workspaceProjectId": project_id, "miscData": misc_data,
            }),
            json!({}),
        )
        .await?;
        Ok(())
    }

    async fn rule(&self, workspace: &str, rule: Value) -> TestResult {
        self.rule_for("Incident", workspace, rule).await
    }

    async fn rule_for(&self, event_type: &str, workspace: &str, rule: Value) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
                   "eventType", "workspaceType", "notificationRule")
               VALUES ($1, 1, $2, 'War room', $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(event_type)
        .bind(workspace)
        .bind(rule)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A rule that groups the project's incidents into an episode.
    async fn group_incidents(&self) -> TestResult {
        self.execute(format!(
            r#"INSERT INTO "IncidentGroupingRule" ("_id", "version", "projectId", "name", "priority",
                   "isEnabled", "enableTimeWindow", "timeWindowMinutes")
               VALUES ('{}', 1, '{}', 'Checkout outages', 1, TRUE, TRUE, 30)"#,
            Uuid::new_v4(),
            self.project
        ))
        .await
    }

    /// The states and severities alerts and maintenance events start in.
    async fn seed_other_kinds(&self) -> TestResult<(Uuid, Uuid)> {
        let project = self.project;
        let (alert_state, alert_severity, scheduled) =
            (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        self.execute(format!(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState")
               VALUES ('{alert_state}', 1, '{project}', 'Created', '#ff0000', 1, TRUE)"#
        ))
        .await?;
        self.execute(format!(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color",
                   "order")
               VALUES ('{alert_severity}', 1, '{project}', 'High', 'high', '#ff0000', 1)"#
        ))
        .await?;
        for (id, name, order, is_scheduled, is_ongoing, is_ended) in [
            (scheduled, "Scheduled", 1, true, false, false),
            (Uuid::new_v4(), "Ongoing", 2, false, true, false),
            (Uuid::new_v4(), "Ended", 3, false, false, true),
        ] {
            self.execute(format!(
                r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name",
                       "slug", "color", "order", "isScheduledState", "isOngoingState",
                       "isEndedState")
                   VALUES ('{id}', 1, '{project}', '{name}', '{id}', '#3b82f6', {order},
                           {is_scheduled}, {is_ongoing}, {is_ended})"#
            ))
            .await?;
        }
        Ok((alert_severity, scheduled))
    }

    /// Somebody of the project, with the account they connected in Slack.
    async fn person(&self, name: &str, slack: &str) -> TestResult<Uuid> {
        let (id, project, team) = (Uuid::new_v4(), self.project, Uuid::new_v4());
        self.execute(format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ('{id}', 1, '{name}', '{name}@acme.test', '{id}')"#
        ))
        .await?;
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
        self.create(
            "WorkspaceUserAuthToken",
            json!({
                "projectId": project, "userId": id, "workspaceType": "Slack",
                "workspaceUserId": slack, "authToken": "xoxp", "miscData": {},
            }),
            json!({}),
        )
        .await?;
        Ok(id)
    }

    /// Updates a record as `user`, a member of the project, as the Dashboard does.
    async fn update_as(&self, table: &str, id: &str, data: Value, user: Uuid) -> TestResult {
        let table = find_table(table).ok_or("no such table")?;
        let mut props = InteractionProps::root();
        props.tenant_id = Some(self.project.to_string());
        props.user_id = Some(user.to_string());
        self.service
            .update_one_by_id(
                table,
                Uuid::parse_str(id)?,
                data.as_object().cloned().unwrap_or_default(),
                None,
                &props,
            )
            .await?;
        Ok(())
    }

    /// Creates a record as `user`, a member of the project, as the Dashboard does.
    async fn create_as(&self, table: &str, row: Value, user: Uuid) -> TestResult<String> {
        let table = find_table(table).ok_or("no such table")?;
        let mut props = InteractionProps::root();
        props.tenant_id = Some(self.project.to_string());
        props.user_id = Some(user.to_string());
        let created = self
            .service
            .create_with(
                table,
                CreateBy::new(row.as_object().cloned().unwrap_or_default(), props),
            )
            .await?;
        Ok(created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("no id")?
            .to_string())
    }

    /// Deletes a record as `user`, a member of the project, as the Dashboard does.
    async fn delete_as(&self, table: &str, id: &str, user: Uuid) -> TestResult {
        let table = find_table(table).ok_or("no such table")?;
        let mut props = InteractionProps::root();
        props.tenant_id = Some(self.project.to_string());
        props.user_id = Some(user.to_string());
        self.service
            .delete_one_by_id(table, Uuid::parse_str(id)?, false, &props)
            .await?;
        Ok(())
    }

    /// The project's monitor status a new monitor starts in.
    async fn seed_monitor_status(&self) -> TestResult {
        self.execute(format!(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "priority", "isOperationalState", "isOfflineState")
               VALUES ('{}', 1, '{}', 'Operational', 'operational', '#22c55e', 1, TRUE, FALSE)"#,
            Uuid::new_v4(),
            self.project
        ))
        .await
    }

    /// Runs the follow-up job a new record's create queued, as the worker runs it.
    async fn run_follow_up(&self, record_id: &str) -> TestResult {
        let payload: Value = sqlx::query_scalar(
            r#"SELECT "payload" FROM "ou_jobs"
               WHERE "queue" = 'RecordCreatedFollowUp' AND "payload"->>'jobName' = 'RecordCreatedFollowUp'
                 AND "payload"->'data'->>'recordId' ILIKE $1"#,
        )
        .bind(record_id)
        .fetch_one(&self.pool)
        .await?;
        self.run_job(
            "RecordCreatedFollowUp",
            FollowUpHandlerKind::RecordCreated,
            payload,
        )
        .await
    }

    /// Takes the next job off the queue of the new records' follow-up jobs and runs it, as a worker
    /// does that has a place free.
    async fn take_a_turn(&self) -> TestResult {
        let queue = PgJobQueue::new(self.pool.clone());
        let job = queue
            .claim_next(RECORD_FOLLOW_UP_QUEUE, "worker-1", Duration::from_secs(60))
            .await?
            .ok_or("no job is due")?;
        self.run_job(
            "RecordCreatedFollowUp",
            FollowUpHandlerKind::RecordCreated,
            job.payload,
        )
        .await?;
        queue.ack(job.id, "worker-1").await?;
        Ok(())
    }

    /// Runs the job that tells an episode's channels of a record a grouping rule added to it, as
    /// the worker runs it.
    async fn run_members_added(&self, episode_id: &str, record_id: &str) -> TestResult {
        let payload: Value = sqlx::query_scalar(
            r#"UPDATE "ou_jobs" SET "status" = 'running'
               WHERE "queue" = 'RecordCreatedFollowUp' AND "payload"->>'jobName' = 'EpisodeMembersAddedPost'
                 AND "payload"->'data'->>'episodeId' ILIKE $1
                 AND "payload"->'data'->'recordIds' @> jsonb_build_array($2::text)
               RETURNING "payload""#,
        )
        .bind(episode_id)
        .bind(record_id)
        .fetch_one(&self.pool)
        .await?;
        self.run_job(
            "EpisodeMembersAddedPost",
            FollowUpHandlerKind::EpisodeMembersAdded,
            payload,
        )
        .await
    }

    /// The worker's stores, posting through the relay as the app wires it.
    fn executor_deps(&self) -> ExecutorDeps {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let dashboard_url = DashboardUrl::new(true, "ou.test");
        let chats: Arc<dyn WorkspaceMessaging> = Arc::new(self.relay.clone());
        let feed = PagingFeed::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            dashboard_url.clone(),
        );
        let runs = OnCallRunFeedRelay::default();
        runs.fill(Arc::new(feed.with_workspace_messaging(Arc::clone(&chats))));
        let paging = FollowUpPaging::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            RecordFeeds::new(dashboard_url, Arc::clone(&chats)),
            runs,
        );
        ExecutorDeps::new(self.pool.clone(), Arc::clone(&self.service), cache)
            .with_env(EnvSource::from_pairs([
                ("HOST", "ou.test"),
                ("HTTP_PROTOCOL", "https"),
            ]))
            .with_on_call_policy_starter(Arc::new(paging))
            .with_workspace_messaging(chats)
    }

    /// Runs the queued follow-up jobs of the monitor's status changes, oldest first, as the
    /// worker runs them: each files its status change in the monitor's feed and posts it.
    async fn run_status_follow_ups(&self, monitor: &str) -> TestResult<usize> {
        let jobs: Vec<(i64, Value)> = sqlx::query_as(
            r#"SELECT "id", "payload" FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1 AND "status" = 'queued'
                 AND "payload"->'data'->>'monitorId' ILIKE $2
               ORDER BY "id""#,
        )
        .bind(MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB)
        .bind(monitor)
        .fetch_all(&self.pool)
        .await?;
        for (id, payload) in &jobs {
            let ctx = WorkerJobContext::new(
                MONITOR_STATUS_CHANGE_FOLLOW_UP_JOB,
                QueueName::Worker,
                payload.clone(),
                JobDeadline::none(),
            );
            follow_up_status_changes(&self.executor_deps(), &ctx)
                .await
                .map_err(|error| format!("{error:?}"))?;
            sqlx::query(r#"UPDATE "ou_jobs" SET "status" = 'completed' WHERE "id" = $1"#)
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        Ok(jobs.len())
    }

    async fn run_job(&self, job: &str, kind: FollowUpHandlerKind, payload: Value) -> TestResult {
        let deps = self.executor_deps();
        let consumer = RecordCreatedFollowUpConsumer::new(deps, kind);
        let ctx = WorkerJobContext::new(
            job,
            QueueName::RecordCreatedFollowUp,
            payload,
            JobDeadline::none(),
        );
        consumer
            .run(ctx)
            .await
            .map_err(|error| format!("{error:?}"))?;
        Ok(())
    }

    /// Moves the incident to the state of that name, as the Dashboard does.
    async fn move_to(&self, incident: &str, state: &str) -> TestResult {
        let (_, state) = self
            .states
            .iter()
            .find(|(name, _)| *name == state)
            .ok_or("no such state")?;
        self.create(
            "IncidentStateTimeline",
            json!({ "projectId": self.project, "incidentId": incident, "incidentStateId": state }),
            json!({}),
        )
        .await?;
        Ok(())
    }

    /// A page of `user` for `incident` as the escalation engine writes it before it sends it:
    /// the run, its line, and the person's page, scheduled; the run pages observers when
    /// `observers`. The run's id.
    async fn page(&self, incident: &str, user: Uuid, observers: bool) -> TestResult<Uuid> {
        let (run, line, page, project) =
            (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), self.project);
        self.execute(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "version", "projectId",
                   "triggeredByIncidentId", "status", "statusMessage", "userNotificationEventType",
                   "isObserverPage")
               VALUES ('{run}', 1, '{project}', '{incident}', 'Executing', 'Started',
                       'Incident Created', {observers})"#
        ))
        .await?;
        self.execute(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "version", "projectId",
                   "onCallDutyPolicyExecutionLogId", "userNotificationEventType", "status",
                   "statusMessage", "alertSentToUserId")
               VALUES ('{line}', 1, '{project}', '{run}', 'Incident Created', 'Executing',
                       'Sending notification to user.', '{user}')"#
        ))
        .await?;
        self.execute(format!(
            r#"INSERT INTO "UserOnCallLog" ("_id", "version", "projectId", "userId",
                   "triggeredByIncidentId", "onCallDutyPolicyExecutionLogId",
                   "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
                   "userNotificationEventType")
               VALUES ('{page}', 1, '{project}', '{user}', '{incident}', '{run}', '{line}',
                       'Scheduled', 'Scheduled', 'Incident Created')"#
        ))
        .await?;
        Ok(run)
    }

    /// Sends the page of `user` the run `run` wrote, as the escalation engine sends it, through
    /// the server's dispatcher, which tells the workspaces through the relay as the app wires it.
    async fn send_page(&self, run: Uuid, user: Uuid) {
        let tracked = InviteTrackingRelay {
            inner: self.relay.clone(),
            invites_completed: Arc::clone(&self.invites_completed),
        };
        let dispatcher = LiveNotificationDispatcher::new(
            self.pool.clone(),
            None,
            "record-channels-secret",
            None,
        )
        .with_workspace_messaging(Arc::new(tracked) as Arc<dyn WorkspaceMessaging>);
        // Whether the person was reached by email or text is not what this is about: they have
        // no way to be reached here.
        let _ = dispatcher
            .dispatch_page_outcome(
                &self.project.to_string(),
                &run.to_string(),
                &user.to_string(),
                "Checkout down",
            )
            .await;
        on_their_way::finish().await;
    }

    /// Waits until `count` background `invite_users` calls triggered by [`Self::send_page`] have
    /// completed (short 10 ms polling up to 5 s).
    async fn wait_until_invites_completed(&self, count: usize) -> TestResult {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while self.invites_completed.load(Ordering::SeqCst) < count {
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "timed out waiting for {count} background invite_users calls (completed {})",
                    self.invites_completed.load(Ordering::SeqCst)
                )
                .into());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Ok(())
    }

    /// What a record's feed says of the events of `event_type`, with each entry's colour, oldest
    /// first: `feed` its table, `column` the record's column there.
    async fn entries(
        &self,
        (feed, column, type_column): (&str, &str, &str),
        record: &str,
        event_type: &str,
    ) -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "{feed}"
               WHERE "{column}" = $1::uuid AND "{type_column}" = $2 ORDER BY "createdAt", "_id""#
        )))
        .bind(record)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The bodies sent to a path that contains `path`, in order.
    fn sent(&self, path: &str) -> Vec<Value> {
        self.workspaces
            .lock()
            .calls
            .iter()
            .filter(|call| format!("{} {}", call.method, call.path).contains(path))
            .map(|call| call.body.clone())
            .collect()
    }

    /// Waits for `count` bodies sent to `path`, which is done in the background.
    async fn sent_soon(&self, path: &str, count: usize) -> Vec<Value> {
        for _ in 0..200 {
            let sent = self.sent(path);
            if sent.len() >= count {
                return sent;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        self.sent(path)
    }
}

/// A Slack message's words.
fn words(message: &Value) -> String {
    let blocks = message["blocks"].as_array().cloned().unwrap_or_default();
    let mut words: Vec<String> = blocks
        .iter()
        .filter_map(|block| {
            block["text"]["text"]
                .as_str()
                .or_else(|| block["elements"][0]["text"].as_str())
                .map(str::to_string)
        })
        .collect();
    if words.is_empty() {
        words.extend(message["text"].as_str().map(str::to_string));
    }
    words.join("\n")
}

// --------------------------------------------------------------- the tests

#[tokio::test]
async fn an_incident_opens_its_slack_channel_and_is_told_there_as_it_changes() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({
                "shouldCreateNewChannel": true,
                "shouldInviteOwnersToNewChannel": true,
                "archiveChannelAutomatically": true,
            }),
        )
        .await?;
    let bob = world.person("bob", "U_BOB").await?;

    // Created with Bob as its owner; a note is written before its channel is open.
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({ "ownerUsers": [bob] }),
        )
        .await?;
    world
        .create(
            "IncidentInternalNote",
            json!({ "projectId": world.project, "incidentId": incident, "note": "Rolling back the deploy" }),
            json!({}),
        )
        .await?;
    assert!(
        world.sent("chat.postMessage").is_empty(),
        "nothing is posted before the channel and its Created card"
    );

    world.run_follow_up(&incident).await?;

    let created = world.sent("conversations.create");
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0]["name"], "incident-1");
    let channel = "C1";
    let posts = world.sent_soon("chat.postMessage", 2).await;
    assert!(posts.len() >= 2, "{posts:?}");
    assert!(
        posts.iter().all(|post| post["channel"] == channel),
        "{posts:?}"
    );
    // The Created card first, the note after it.
    assert!(
        words(&posts[0]).contains("Checkout down"),
        "{}",
        words(&posts[0])
    );
    assert!(
        posts[1..]
            .iter()
            .any(|post| words(post).contains("Rolling back the deploy")),
        "{posts:?}"
    );
    // Bob, its owner, is in its channel.
    let invited = world.sent_soon("conversations.invite", 1).await;
    assert!(
        invited.iter().any(|invite| invite["users"]
            .as_str()
            .is_some_and(|users| users.contains("U_BOB"))),
        "{invited:?}"
    );

    // A change of state is told in its channel.
    let before = world.sent("chat.postMessage").len();
    world.move_to(&incident, "Acknowledged").await?;
    let posts = world.sent_soon("chat.postMessage", before + 1).await;
    assert!(
        posts[before..]
            .iter()
            .any(|post| words(post).contains("Acknowledged")),
        "{posts:?}"
    );

    // Resolved, it is told so and its channel is archived, as its rule asks.
    let before = posts.len();
    world.move_to(&incident, "Resolved").await?;
    let posts = world.sent_soon("chat.postMessage", before + 1).await;
    assert!(
        posts[before..]
            .iter()
            .any(|post| words(post).contains("Resolved")),
        "{posts:?}"
    );
    let archived = world.sent_soon("conversations.archive", 1).await;
    assert_eq!(archived.len(), 1, "{archived:?}");
    assert_eq!(archived[0]["channel"], channel);
    Ok(())
}

/// #14506: an incident with a long description is told in each workspace with as much of it as the
/// workspace's rule asks for, when it is created and when the description is edited. Its feed has
/// all of it.
#[tokio::test]
async fn a_long_description_is_told_as_shortly_as_a_rule_asks() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    for (workspace, description) in [("Slack", "FirstLines"), ("MicrosoftTeams", "None")] {
        world.connect(workspace).await?;
        let rule = json!({ "shouldCreateNewChannel": true, "descriptionToPost": description });
        world.rule(workspace, rule).await?;
    }
    let bob = world.person("bob", "U_BOB").await?;
    let steps = |doing: &str| {
        let steps = (1..=8).map(|step| format!("{step}. {doing} host {step}"));
        steps.collect::<Vec<_>>().join("\n")
    };
    let incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project, "title": "Checkout down",
                "description": steps("Restart"), "incidentSeverityId": world.severity,
            }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&incident).await?;
    let page = format!(
        "https://ou.test/dashboard/{}/incidents/{incident}",
        world.project
    );
    let link = format!("<{page}|Read the full description>");

    let slack = words(&world.sent_soon("chat.postMessage", 1).await[0]);
    assert!(
        slack.contains("Checkout down") && slack.contains("Restart host 5"),
        "{slack}"
    );
    assert!(
        slack.contains(&link) && !slack.contains("host 6"),
        "{slack}"
    );
    let teams = world.sent_soon("/v3/conversations/", 1).await[0].to_string();
    assert!(
        teams.contains("Checkout down") && !teams.contains("Restart"),
        "{teams}"
    );

    world
        .update_as(
            "Incident",
            &incident,
            json!({ "description": steps("Replace") }),
            bob,
        )
        .await?;
    let slack = words(&world.sent_soon("chat.postMessage", 2).await[1]);
    assert!(
        slack.contains("*Incident Description*:") && slack.contains("Replace host 5"),
        "{slack}"
    );
    assert!(
        slack.contains(&link) && !slack.contains("host 6"),
        "{slack}"
    );
    let teams = world.sent_soon("/v3/conversations/", 2).await[1].to_string();
    assert!(
        teams.contains("**Incident Description** changed.") && !teams.contains("Replace"),
        "{teams}"
    );

    for (event_type, last) in [
        ("IncidentCreated", "8. Restart host 8"),
        ("IncidentUpdated", "8. Replace host 8"),
    ] {
        let said = world.entries(INCIDENT_FEED, &incident, event_type).await?;
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].0.contains(last), "{said:?}");
        assert!(!said[0].0.contains("Read the full description"), "{said:?}");
    }
    Ok(())
}

/// #18534: however many alerts of another project wait for their channels, a new incident has its
/// own within the next two turns of a worker.
#[tokio::test]
async fn an_incidents_channel_does_not_wait_behind_the_alert_storm_of_another_project() -> TestResult
{
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let storming = Uuid::new_v4().to_string();
    for _ in 0..500 {
        let alert = Uuid::new_v4().to_string();
        let alert = WorkspaceRecord::new(storming.clone(), WorkspaceEventType::Alert, alert);
        hold(Some(&world.pool), &alert).await;
        let_go(Some(&world.pool), &alert, false).await;
    }

    world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    for _ in 0..2 {
        world.take_a_turn().await?;
    }

    let created = world.sent("conversations.create");
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0]["name"], "incident-1");
    let still_waiting: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "status" = 'queued' AND "payload" #>> '{data,projectId}' = $1"#,
    )
    .bind(&storming)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(still_waiting, 499);
    Ok(())
}

#[test]
fn each_follow_up_job_waits_in_the_line_of_its_project() -> TestResult {
    on_a_deep_stack(each_follow_up_job_naming_its_project)
}

/// #18534: whatever a follow-up job is for, it names its project, by which the turns go.
async fn each_follow_up_job_naming_its_project() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.group_incidents().await?;
    // Some are off the queue again by the time their write answers.
    sqlx::raw_sql(
        r#"CREATE TABLE "queued" ("job" TEXT, "project" TEXT);
           CREATE FUNCTION note_queued() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               INSERT INTO "queued"
               VALUES (NEW."payload"->>'jobName', NEW."payload" #>> '{data,projectId}');
               RETURN NULL;
           END $$;
           CREATE TRIGGER note_queued AFTER INSERT ON "ou_jobs" FOR EACH ROW
           WHEN (NEW."queue" = 'RecordCreatedFollowUp') EXECUTE FUNCTION note_queued()"#,
    )
    .execute(&world.pool)
    .await?;

    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    let title = json!({ "title": "Checkout down for everyone" });
    world
        .service
        .update_one_by_id(
            find_table("Incident").ok_or("no such table")?,
            Uuid::parse_str(&incident)?,
            title.as_object().cloned().unwrap_or_default(),
            None,
            &InteractionProps::root(),
        )
        .await?;
    let (_, acknowledged) = world.states[1];
    world
        .create(
            "IncidentStateTimeline",
            json!({ "projectId": world.project, "incidentId": incident, "incidentStateId": acknowledged }),
            json!({ "deferStateChangeFeed": true }),
        )
        .await?;

    let queued: Vec<(String, Option<String>)> =
        sqlx::query_as(r#"SELECT DISTINCT "job", "project" FROM "queued" ORDER BY "job""#)
            .fetch_all(&world.pool)
            .await?;
    let expected = [
        "EpisodeMembersAddedPost",
        "RecordChangedPaging",
        "RecordCreatedFollowUp",
        "RecordLineOwed",
        "RecordStateChangeFollowUp",
        "RecordStateChangeSteps",
    ]
    .map(|job| (job.to_string(), Some(world.project.to_string())));
    assert_eq!(queued, expected);
    Ok(())
}

impl World {
    /// Takes the jobs of the lines that changes still owe a feed off their queue, as a worker does
    /// whose time they wait for no longer: what each is told.
    async fn take_owed_lines(&self) -> TestResult<Vec<Value>> {
        let jobs: Vec<(Value, bool)> = sqlx::query_as(
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' = 'RecordLineOwed'
               RETURNING "payload", "available_at" <= NOW()"#,
        )
        .fetch_all(&self.pool)
        .await?;
        assert!(jobs.iter().all(|(_, may_run)| *may_run), "{jobs:?}");
        Ok(jobs.into_iter().map(|(told, _)| told).collect())
    }

    /// Writes a line that is owed, as the worker writes it.
    async fn write_owed_line(&self, told: &Value) -> TestResult {
        let kind = FollowUpHandlerKind::OwedLine;
        self.run_job("RecordLineOwed", kind, told.clone()).await
    }

    /// The time that each line of a record's feed that says `words` is given.
    async fn lines_saying(
        &self,
        (feed, column, _): (&str, &str, &str),
        record: &str,
        words: &str,
    ) -> TestResult<Vec<chrono::DateTime<chrono::Utc>>> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "postedAt" FROM "{feed}"
               WHERE "{column}" = $1::uuid AND strpos("feedInfoInMarkdown", $2) > 0"#
        )))
        .bind(record)
        .bind(words)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// #19147: what an edit changed is in its record's feed, and told in its channels, also where the
/// feed could not be written right after the edit: once, dated at the edit. A line that is refused,
/// as its record is gone, is given up.
#[test]
fn an_edit_is_told_once_also_where_its_line_failed_at_first() -> TestResult {
    on_a_deep_stack(an_edit_whose_line_failed_at_first)
}

async fn an_edit_whose_line_failed_at_first() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (incident, bob) = world.incident_in_its_channels().await?;
    let title = "Checkout down for everyone";
    let is_told = |post: &Value| words(post).contains(title);
    let of_an_edit = r#"NEW."incidentFeedEventType" = 'IncidentUpdated'"#;
    fail_next(&world.pool, "IncidentFeed", "INSERT", of_an_edit).await?;
    world
        .update_as("Incident", &incident, json!({ "title": title }), bob)
        .await?;
    let edited_by = chrono::Utc::now();
    assert!(has_failed(&world.pool).await?);
    let lines = world.lines_saying(INCIDENT_FEED, &incident, title).await?;
    assert!(lines.is_empty(), "{lines:?}");
    let owed = world.take_owed_lines().await?;
    assert_eq!(owed.len(), 1, "{owed:?}");

    world.write_owed_line(&owed[0]).await?;
    let lines = world.lines_saying(INCIDENT_FEED, &incident, title).await?;
    assert!(
        matches!(lines.as_slice(), [at] if *at < edited_by),
        "{lines:?}, all before {edited_by}"
    );
    let authors = world
        .authors(INCIDENT_FEED, &incident, "IncidentUpdated")
        .await?;
    assert_eq!(authors, [Some(bob)]);
    world.slack_post_soon(is_told).await.ok_or("no message")?;
    let posts = world.sent("chat.postMessage");
    let told = posts.iter().filter(|post| is_told(post)).count();
    assert_eq!(told, 1, "{posts:?}");

    // A server that stopped before it was done with the job leaves the line to the next one.
    world.write_owed_line(&owed[0]).await?;
    let lines = world.lines_saying(INCIDENT_FEED, &incident, title).await?;
    assert_eq!(lines.len(), 1, "{lines:?}");

    let of_an_owner = r#"NEW."incidentFeedEventType" = 'OwnerUserAdded'"#;
    fail_next(&world.pool, "IncidentFeed", "INSERT", of_an_owner).await?;
    let owner = json!({ "projectId": world.project, "incidentId": incident, "userId": bob });
    world.create_as("IncidentOwnerUser", owner, bob).await?;
    assert!(has_failed(&world.pool).await?);
    let owed = world.take_owed_lines().await?;
    assert_eq!(owed.len(), 1, "{owed:?}");
    world.delete_as("Incident", &incident, bob).await?;
    world.write_owed_line(&owed[0]).await
}

/// #19147: an edit of an alert, an episode, a maintenance event or a monitor keeps its line until
/// it is written, as one of an incident does.
#[test]
fn an_edit_of_each_kind_of_record_keeps_its_line() -> TestResult {
    on_a_deep_stack(edits_of_each_kind_whose_lines_fail_at_first)
}

async fn edits_of_each_kind_whose_lines_fail_at_first() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (alert_severity, scheduled) = world.seed_other_kinds().await?;
    world.seed_monitor_status().await?;
    let bob = world.person("bob", "U_BOB").await?;
    let (project, now) = (world.project, chrono::Utc::now());
    let kinds = [
        (
            "Alert",
            ALERT_FEED,
            json!({ "projectId": project, "title": "Disk full", "alertSeverityId": alert_severity }),
        ),
        (
            "AlertEpisode",
            (
                "AlertEpisodeFeed",
                "alertEpisodeId",
                "alertEpisodeFeedEventType",
            ),
            json!({ "projectId": project, "title": "Disks full", "alertSeverityId": alert_severity }),
        ),
        (
            "IncidentEpisode",
            (
                "IncidentEpisodeFeed",
                "incidentEpisodeId",
                "incidentEpisodeFeedEventType",
            ),
            json!({ "projectId": project, "title": "Checkout outage", "incidentSeverityId": world.severity }),
        ),
        (
            "ScheduledMaintenance",
            (
                "ScheduledMaintenanceFeed",
                "scheduledMaintenanceId",
                "scheduledMaintenanceFeedEventType",
            ),
            json!({
                "projectId": project, "title": "Database upgrade",
                "currentScheduledMaintenanceStateId": scheduled,
                "startsAt": now.to_rfc3339(), "endsAt": (now + chrono::Duration::hours(1)).to_rfc3339(),
            }),
        ),
        (
            "Monitor",
            MONITOR_FEED,
            json!({ "projectId": project, "name": "Checkout API", "monitorType": "Manual" }),
        ),
    ];
    for (table, feed, record) in kinds {
        let edit = if record.get("title").is_some() {
            json!({ "title": "Renamed" })
        } else {
            json!({ "name": "Renamed" })
        };
        let id = world.create(table, record, json!({})).await?;
        let of_the_edit = r#"NEW."feedInfoInMarkdown" LIKE '%Renamed%'"#;
        fail_next(&world.pool, feed.0, "INSERT", of_the_edit).await?;
        world.update_as(table, &id, edit, bob).await?;
        assert!(has_failed(&world.pool).await?, "{table}");
        let owed = world.take_owed_lines().await?;
        assert_eq!(owed.len(), 1, "{table}: {owed:?}");
        world.write_owed_line(&owed[0]).await?;
        let lines = world.lines_saying(feed, &id, "Renamed").await?;
        assert_eq!(lines.len(), 1, "{table}: {lines:?}");
    }
    Ok(())
}

/// Issue #21679: saving a note, title, owner, severity, or state of an incident answers as soon
/// as the change is stored in PostgreSQL without waiting on a hanging Slack server, and the chat
/// posts are delivered once Slack responds.
#[tokio::test]
async fn saving_note_title_owner_severity_and_state_does_not_wait_on_hanging_slack() -> TestResult {
    let pause_slot: Arc<Mutex<Option<tokio::sync::watch::Receiver<bool>>>> =
        Arc::new(Mutex::new(None));
    let Some(world) = World::build_with_gate(false, Some(Arc::clone(&pause_slot))).await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let bob = world.person("bob", "U_BOB").await?;
    let high_severity = Uuid::new_v4();
    world
        .execute(format!(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug",
                   "color", "order")
               VALUES ('{high_severity}', 1, '{}', 'Major', 'major', '#f97316', 2)"#,
            world.project
        ))
        .await?;

    let incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "API latency spike",
                "incidentSeverityId": world.severity,
            }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&incident).await?;
    let before = world.sent_soon("chat.postMessage", 1).await.len();

    // Hang Slack's chat.postMessage behind a gate so any synchronous post would block forever.
    let (release_tx, release_rx) = tokio::sync::watch::channel(false);
    *pause_slot.lock() = Some(release_rx);

    let save_deadline = Duration::from_secs(2);
    let started = std::time::Instant::now();

    // 1. Private note
    tokio::time::timeout(
        save_deadline,
        world.create_as(
            "IncidentInternalNote",
            json!({
                "projectId": world.project,
                "incidentId": incident,
                "note": "Investigating upstream timeout",
            }),
            bob,
        ),
    )
    .await
    .map_err(|_| "saving private note waited on hanging Slack")??;

    // 2. Title update
    tokio::time::timeout(
        save_deadline,
        world.update_as(
            "Incident",
            &incident,
            json!({ "title": "API latency spike in us-east" }),
            bob,
        ),
    )
    .await
    .map_err(|_| "updating title waited on hanging Slack")??;

    // 3. Owner added
    tokio::time::timeout(
        save_deadline,
        world.create_as(
            "IncidentOwnerUser",
            json!({
                "projectId": world.project,
                "incidentId": incident,
                "userId": bob,
            }),
            bob,
        ),
    )
    .await
    .map_err(|_| "adding owner waited on hanging Slack")??;

    // 4. Severity update
    tokio::time::timeout(
        save_deadline,
        world.update_as(
            "Incident",
            &incident,
            json!({ "incidentSeverityId": high_severity }),
            bob,
        ),
    )
    .await
    .map_err(|_| "updating severity waited on hanging Slack")??;

    // 5. State change (Acknowledged)
    tokio::time::timeout(save_deadline, world.move_to(&incident, "Acknowledged"))
        .await
        .map_err(|_| "changing state waited on hanging Slack")??;

    assert!(
        started.elapsed() < Duration::from_secs(3),
        "all 5 saves should complete promptly without waiting on Slack, took {:?}",
        started.elapsed()
    );
    // Nothing was posted to Slack yet while chat.postMessage is paused.
    assert_eq!(world.sent("chat.postMessage").len(), before);

    // Release Slack and verify the queued posts all land in the channel.
    *pause_slot.lock() = None;
    let _ = release_tx.send(true);
    let posts = world.sent_soon("chat.postMessage", before + 5).await;
    let combined: String = posts[before..]
        .iter()
        .map(words)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        combined.contains("Investigating upstream timeout"),
        "expected note post in Slack, got: {combined}"
    );
    assert!(
        combined.contains("API latency spike in us-east"),
        "expected title update post in Slack, got: {combined}"
    );
    assert!(
        combined.contains("Acknowledged"),
        "expected state change post in Slack, got: {combined}"
    );
    Ok(())
}

/// #19147: the job that keeps a line is gone once the line is written.
#[test]
fn a_line_that_is_written_leaves_no_job() -> TestResult {
    on_a_deep_stack(changes_whose_lines_are_written_at_once)
}

async fn changes_whose_lines_are_written_at_once() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let bob = world.person("bob", "U_BOB").await?;
    let incident = json!({
        "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity,
    });
    let incident = world.create("Incident", incident, json!({})).await?;
    let (page, project) = (Uuid::new_v4(), world.project);
    world
        .execute(format!(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
                   "showIncidentsOnStatusPage", "isArchived")
               VALUES ('{page}', 1, '{project}', 'Public', '{page}', TRUE, FALSE)"#
        ))
        .await?;
    for edit in [
        json!({ "title": "Checkout slow", "postmortemNote": "The disk was full." }),
        json!({ "statusPages": [{ "_id": page }] }),
    ] {
        world.update_as("Incident", &incident, edit, bob).await?;
    }
    let owner = json!({ "projectId": world.project, "incidentId": incident, "userId": bob });
    let owner = world.create_as("IncidentOwnerUser", owner, bob).await?;
    world.delete_as("IncidentOwnerUser", &owner, bob).await?;
    for (event_type, count) in [
        ("IncidentUpdated", 2),
        ("PostmortemNote", 1),
        ("OwnerUserAdded", 1),
        ("OwnerUserRemoved", 1),
    ] {
        let said = world.entries(INCIDENT_FEED, &incident, event_type).await?;
        assert_eq!(said.len(), count, "{event_type}: {said:?}");
    }
    let shown = "**Incident was updated.**\n\n**📣 Status Pages Added**:\n- [Public](";
    let lines = world.lines_saying(INCIDENT_FEED, &incident, shown).await?;
    assert_eq!(lines.len(), 1, "{lines:?}");
    let left = world.take_owed_lines().await?;
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}

/// #17047: a run that pages as its incident is created is told in the incident's channel after
/// the message that says what the incident is, and that one message is edited as the run goes on.
#[tokio::test]
async fn a_run_is_told_after_its_new_incident_is_announced() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let ana = world.person("ana", "U_ANA").await?;
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    // Ana's page is written, and the run's hooks ask for its message.
    let run = world.page(&incident, ana, false).await?;
    let run_table = find_table("OnCallDutyPolicyExecutionLog").ok_or("no such table")?;
    let say = |message: &str| {
        json!({ "statusMessage": message })
            .as_object()
            .cloned()
            .unwrap_or_default()
    };
    world
        .service
        .update_one_by_id(
            run_table,
            run,
            say("Paging"),
            None,
            &InteractionProps::root(),
        )
        .await?;
    on_their_way::finish().await;
    assert!(world.sent("chat.postMessage").is_empty());

    world.run_follow_up(&incident).await?;
    on_their_way::finish().await;
    let posts = world.sent("chat.postMessage");
    let about_run = |post: &Value| words(post).contains("is paging for");
    let told = posts.iter().position(about_run).ok_or("not told")?;
    assert!(words(&posts[0]).contains("Checkout down"), "{posts:?}");
    assert!(told > 0, "{posts:?}");
    assert_eq!(posts[told]["channel"], "C1");
    assert!(words(&posts[told]).contains("*ana*"), "{}", posts[told]);
    assert_eq!(posts.iter().filter(|post| about_run(post)).count(), 1);

    // The page went out: the message says so where it is.
    world
        .execute(format!(
            r#"UPDATE "OnCallDutyPolicyExecutionLogTimeline" SET "status" = 'Notification Sent'
               WHERE "onCallDutyPolicyExecutionLogId" = '{run}'"#
        ))
        .await?;
    world
        .service
        .update_one_by_id(
            run_table,
            run,
            say("Paged"),
            None,
            &InteractionProps::root(),
        )
        .await?;
    on_their_way::finish().await;
    let edits = world.sent("chat.update");
    let edited = edits
        .iter()
        .rfind(|edit| about_run(edit))
        .ok_or("not edited")?;
    assert_eq!(edited["channel"], "C1");
    assert!(words(edited).contains("*ana*: paged once"), "{edited}");
    assert_eq!(world.sent("chat.postMessage").len(), posts.len());
    Ok(())
}

#[tokio::test]
async fn an_incident_opens_its_microsoft_teams_channel_and_posts_its_created_card() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("MicrosoftTeams").await?;
    world
        .rule(
            "MicrosoftTeams",
            json!({ "shouldCreateNewChannel": true, "existingTeam": TEAM, "teamToCreateChannelIn": TEAM }),
        )
        .await?;
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&incident).await?;

    let created = world.sent(&format!("POST /v1.0/teams/{TEAM}/channels"));
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0]["displayName"], "incident-1");
    let activities = world.sent_soon("/activities", 1).await;
    assert!(!activities.is_empty());
    assert!(
        activities[0].to_string().contains("Checkout down"),
        "{}",
        activities[0]
    );
    Ok(())
}

#[tokio::test]
async fn alerts_episodes_and_maintenance_events_open_their_channels_and_hear_their_notes(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let (alert_severity, scheduled) = world.seed_other_kinds().await?;
    let now = chrono::Utc::now();
    let kinds = [
        (
            "Alert",
            "Alert",
            json!({ "projectId": world.project, "title": "Disk full", "alertSeverityId": alert_severity }),
            "AlertInternalNote",
            "alertId",
        ),
        (
            "Incident Episode",
            "IncidentEpisode",
            json!({ "projectId": world.project, "title": "Checkout outage" }),
            "IncidentEpisodeInternalNote",
            "incidentEpisodeId",
        ),
        (
            "Scheduled Maintenance",
            "ScheduledMaintenance",
            json!({
                "projectId": world.project, "title": "Database upgrade",
                "currentScheduledMaintenanceStateId": scheduled,
                "startsAt": now.to_rfc3339(), "endsAt": (now + chrono::Duration::hours(1)).to_rfc3339(),
            }),
            "ScheduledMaintenanceInternalNote",
            "scheduledMaintenanceId",
        ),
    ];
    for (event_type, ..) in &kinds {
        world
            .rule_for(
                event_type,
                "Slack",
                json!({ "shouldCreateNewChannel": true }),
            )
            .await?;
    }
    for (event_type, table, record, note_table, note_column) in kinds {
        let opened = world.sent("conversations.create").len();
        let posted = world.sent("chat.postMessage").len();
        let title = record["title"].as_str().unwrap_or_default().to_string();
        let id = world.create(table, record, json!({})).await?;
        world.run_follow_up(&id).await?;

        let created = world.sent("conversations.create");
        assert_eq!(created.len(), opened + 1, "{event_type}: {created:?}");
        let posts = world.sent_soon("chat.postMessage", posted + 1).await;
        let card = posts.get(posted).ok_or("no Created card")?;
        assert!(
            words(card).contains(&title),
            "{event_type}: {}",
            words(card)
        );
        let channel = card["channel"].clone();

        let mut note =
            json!({ "projectId": world.project, "note": format!("Looking into {title}") });
        note[note_column] = json!(id);
        world.create(note_table, note, json!({})).await?;
        let posts = world.sent_soon("chat.postMessage", posted + 2).await;
        assert!(
            posts[posted + 1..]
                .iter()
                .any(|post| post["channel"] == channel
                    && words(post).contains(&format!("Looking into {title}"))),
            "{event_type}: {posts:?}"
        );
    }
    Ok(())
}

/// A new title of an episode or of a maintenance event, and a new severity of an episode, are in
/// the topic of its channel soon after they are saved (#17653).
#[tokio::test]
async fn the_topic_of_a_channel_follows_the_title_and_the_severity_of_its_record() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let ana = world.person("ana", "U_ANA").await?;
    let (high, scheduled) = world.seed_other_kinds().await?;
    let (low, minor, project) = (Uuid::new_v4(), Uuid::new_v4(), world.project);
    for (table, id, name) in [
        ("AlertSeverity", low, "Low"),
        ("IncidentSeverity", minor, "Minor"),
    ] {
        world
            .execute(format!(
                r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{id}', 1, '{project}', '{name}', '{id}', '#eab308', 2)"#
            ))
            .await?;
    }
    let now = chrono::Utc::now();
    let kinds = [
        (
            "Alert Episode",
            "AlertEpisode",
            json!({ "projectId": project, "title": "Disk full", "alertSeverityId": high }),
            vec![
                (
                    json!({ "title": "Disks full" }),
                    "High · Created · Disks full",
                ),
                (
                    json!({ "alertSeverityId": low }),
                    "Low · Created · Disks full",
                ),
            ],
        ),
        (
            "Incident Episode",
            "IncidentEpisode",
            json!({ "projectId": project, "title": "Checkout outage", "incidentSeverityId": world.severity }),
            vec![
                (
                    json!({ "title": "Payments outage" }),
                    "Critical · Identified · Payments outage",
                ),
                (
                    json!({ "incidentSeverityId": minor }),
                    "Minor · Identified · Payments outage",
                ),
            ],
        ),
        (
            "Scheduled Maintenance",
            "ScheduledMaintenance",
            json!({
                "projectId": project, "title": "Database upgrade",
                "currentScheduledMaintenanceStateId": scheduled,
                "startsAt": now.to_rfc3339(), "endsAt": (now + chrono::Duration::hours(1)).to_rfc3339(),
            }),
            vec![(
                json!({ "title": "Database move" }),
                "Scheduled · Database move",
            )],
        ),
    ];
    for (event_type, table, record, edits) in kinds {
        world
            .rule_for(
                event_type,
                "Slack",
                json!({ "shouldCreateNewChannel": true }),
            )
            .await?;
        let id = world.create(table, record, json!({})).await?;
        world.run_follow_up(&id).await?;
        for (edit, topic) in edits {
            let before = world.sent("conversations.setTopic").len();
            world.update_as(table, &id, edit, ana).await?;
            let set = world.sent_soon("conversations.setTopic", before + 1).await;
            assert_eq!(set.len(), before + 1, "{event_type}: {set:?}");
            assert_eq!(set[before]["topic"], topic, "{event_type}");
        }
    }
    Ok(())
}
#[tokio::test]
async fn a_role_given_on_an_incident_is_told_in_its_channel() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let bob = world.person("bob", "U_BOB").await?;
    let role = Uuid::new_v4();
    world
        .execute(format!(
            r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color",
                   "isPrimaryRole", "isDeleteable", "canAssignMultipleUsers", "createdAt",
                   "updatedAt")
               VALUES ('{role}', 1, '{}', 'Responder', '{role}', '#8b5cf6', FALSE, TRUE, TRUE,
                       NOW(), NOW())"#,
            world.project
        ))
        .await?;
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&incident).await?;
    let posted = world.sent_soon("chat.postMessage", 1).await.len();
    assert!(posted >= 1, "the Created card is out");

    // Bob is given a role: the incident's channel hears of it, in Node's words.
    world
        .create(
            "IncidentMember",
            json!({ "projectId": world.project, "incidentId": incident, "userId": bob, "incidentRoleId": role }),
            json!({}),
        )
        .await?;
    let posts = world.sent_soon("chat.postMessage", posted + 1).await;
    assert!(
        posts[posted..].iter().any(|post| {
            let said = words(post);
            post["channel"] == "C1" && said.contains("Responder") && said.contains("bob")
        }),
        "{posts:?}"
    );
    Ok(())
}

#[test]
fn an_episode_a_grouping_rule_opens_opens_its_channel_with_its_created_card() -> TestResult {
    on_a_deep_stack(an_episode_a_grouping_rule_opens_opening_its_channel)
}

async fn an_episode_a_grouping_rule_opens_opening_its_channel() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule_for(
            "Incident Episode",
            "Slack",
            json!({ "shouldCreateNewChannel": true }),
        )
        .await?;
    world.group_incidents().await?;

    // An incident the rule groups opens an episode, whose follow-up job opens its channel.
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    let (episode, title): (String, String) = sqlx::query_as(
        r#"SELECT e."_id"::text, e."title" FROM "IncidentEpisodeMember" m
           JOIN "IncidentEpisode" e ON e."_id" = m."incidentEpisodeId"
           WHERE m."incidentId" = $1::uuid"#,
    )
    .bind(&incident)
    .fetch_one(&world.pool)
    .await?;
    world.run_follow_up(&episode).await?;

    let created = world.sent("conversations.create");
    assert_eq!(created.len(), 1, "{created:?}");
    let posts = world.sent_soon("chat.postMessage", 1).await;
    let card = posts.first().ok_or("no Created card")?;
    assert_eq!(card["channel"], "C1", "{card}");
    assert!(words(card).contains(&title), "{}", words(card));

    // The next incident the rule groups joins the episode, and its channel is told of both at once.
    let posted = world.sent("chat.postMessage").len();
    let next = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down again", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    let joined: String = sqlx::query_scalar(
        r#"SELECT "incidentEpisodeId"::text FROM "IncidentEpisodeMember" WHERE "incidentId" = $1::uuid"#,
    )
    .bind(&next)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(joined, episode);
    world.run_members_added(&episode, &next).await?;
    let posts = world.sent_soon("chat.postMessage", posted + 1).await;
    assert!(
        posts[posted..].iter().any(|post| {
            let said = words(post);
            post["channel"] == "C1"
                && said.contains("2 incidents")
                && said.contains("added to episode")
                && said.contains("Checkout down again")
        }),
        "{posts:?}"
    );
    Ok(())
}

/// Who was invited, in the Slack invitations `invites`.
fn invited(invites: &[Value]) -> Vec<String> {
    invites
        .iter()
        .filter_map(|invite| invite["users"].as_str())
        .flat_map(|users| users.split(','))
        .map(str::to_string)
        .collect()
}

/// The person a page reaches joins the channel of the incident it pages for whose rule adds
/// on-call responders, as soon as they are paged (Node's
/// `runWorkspaceRulesForOnCallNotification`); somebody a run pages as an observer is kept
/// informed and not pulled in, and a rule that adds no on-call responders adds nobody paged.
#[tokio::test]
async fn the_person_a_page_reaches_joins_the_incidents_channel() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule(
            "Slack",
            json!({
                "shouldCreateNewChannel": true,
                "shouldAutomaticallyInviteOnCallUsersToNewChannel": true,
            }),
        )
        .await?;
    let ada = world.person("ada", "U_ADA").await?;
    let bob = world.person("bob", "U_BOB").await?;
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&incident).await?;
    assert_eq!(world.sent("conversations.create").len(), 1);
    assert_eq!(
        invited(&world.sent("conversations.invite")),
        Vec::<String>::new()
    );

    // Bob is paged as an observer, then Ada as a responder: Ada joins the channel, Bob does not.
    let observing = world.page(&incident, bob, true).await?;
    world.send_page(observing, bob).await;
    let responding = world.page(&incident, ada, false).await?;
    world.send_page(responding, ada).await;
    let invites = world.sent_soon("conversations.invite", 1).await;
    world.wait_until_invites_completed(1).await?;
    assert_eq!(invited(&invites), ["U_ADA"], "{invites:?}");
    assert!(
        invites.iter().all(|invite| invite["channel"] == "C1"),
        "{invites:?}"
    );
    assert_eq!(invited(&world.sent("conversations.invite")), ["U_ADA"]);
    Ok(())
}

/// A rule that opens a channel and adds no on-call responders adds nobody a page reaches.
#[tokio::test]
async fn a_rule_that_adds_no_on_call_responders_adds_nobody_paged() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let ada = world.person("ada", "U_ADA").await?;
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&incident).await?;
    assert_eq!(world.sent("conversations.create").len(), 1);

    let run = world.page(&incident, ada, false).await?;
    world.send_page(run, ada).await;
    world.wait_until_invites_completed(1).await?;
    assert_eq!(
        invited(&world.sent("conversations.invite")),
        Vec::<String>::new()
    );
    Ok(())
}

const INCIDENT_FEED: (&str, &str, &str) = ("IncidentFeed", "incidentId", "incidentFeedEventType");
const MONITOR_FEED: (&str, &str, &str) = ("MonitorFeed", "monitorId", "monitorFeedEventType");
const POLICY_FEED: (&str, &str, &str) = (
    "OnCallDutyPolicyFeed",
    "onCallDutyPolicyId",
    "onCallDutyPolicyFeedEventType",
);
const ALERT_FEED: (&str, &str, &str) = ("AlertFeed", "alertId", "alertFeedEventType");

/// An alert linked to an incident, then unlinked, is told in Node's words on both records'
/// feeds (`IncidentAlertService.createLinkFeedItems`), and in the incident's channel by the person
/// who linked it.
#[tokio::test]
async fn an_alert_linked_to_an_incident_is_told_on_both_feeds_and_in_the_incidents_channel(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let (alert_severity, _) = world.seed_other_kinds().await?;
    let ada = world.person("ada", "U_ADA").await?;
    let alert = world
        .create(
            "Alert",
            json!({ "projectId": world.project, "title": "Disk full", "alertSeverityId": alert_severity }),
            json!({}),
        )
        .await?;
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&incident).await?;
    let posted = world.sent_soon("chat.postMessage", 1).await.len();

    // Ada links the alert to the incident.
    let link = world
        .create(
            "IncidentAlert",
            json!({ "projectId": world.project, "incidentId": incident, "alertId": alert, "createdByUserId": ada }),
            json!({}),
        )
        .await?;
    let project = world.project;
    let alert_page = format!("https://ou.test/dashboard/{project}/alerts/{alert}");
    let incident_page = format!("https://ou.test/dashboard/{project}/incidents/{incident}");
    let linked = world
        .entries(INCIDENT_FEED, &incident, "AlertLinked")
        .await?;
    assert_eq!(linked.len(), 1, "{linked:?}");
    let (said, color) = &linked[0];
    assert!(said.starts_with("🔗 Linked **[Alert #1]("), "{said}");
    assert!(said.contains(&format!("]({alert_page})**")), "{said}");
    assert!(said.contains(")** to **[Incident #1]("), "{said}");
    assert!(said.ends_with(")**: Disk full"), "{said}");
    assert_eq!(color, "#ffbf53");
    let on_alert = world
        .entries(ALERT_FEED, &alert, "LinkedToIncident")
        .await?;
    assert_eq!(on_alert.len(), 1, "{on_alert:?}");
    assert!(
        on_alert[0].0.starts_with("🔗 Linked to **[Incident #1]("),
        "{on_alert:?}"
    );
    assert!(
        on_alert[0].0.contains(&format!("]({incident_page})**")),
        "{on_alert:?}"
    );
    assert!(
        on_alert[0].0.ends_with(")**: Checkout down"),
        "{on_alert:?}"
    );
    // In the incident's channel, by Ada.
    let posts = world.sent_soon("chat.postMessage", posted + 1).await;
    let told = posts[posted..]
        .iter()
        .map(words)
        .find(|said| said.contains("Alert #1"))
        .ok_or("the link is not told in the channel")?;
    // "Ada linked …": the post opens with who made the change.
    assert!(told.contains("ada") && told.contains("linked"), "{told}");

    // Unlinked.
    let link_table = find_table("IncidentAlert").ok_or("IncidentAlert")?;
    world
        .service
        .delete_by(
            link_table,
            DeleteBy::new(
                json!({ "_id": link })
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                InteractionProps::root(),
            ),
        )
        .await?;
    let unlinked = world
        .entries(INCIDENT_FEED, &incident, "AlertUnlinked")
        .await?;
    assert_eq!(unlinked.len(), 1, "{unlinked:?}");
    assert!(
        unlinked[0].0.starts_with("Unlinked **[Alert #1]("),
        "{unlinked:?}"
    );
    assert!(
        unlinked[0].0.contains(")** from **[Incident #1]("),
        "{unlinked:?}"
    );
    assert_eq!(unlinked[0].1, "#6b7280");
    let off_alert = world
        .entries(ALERT_FEED, &alert, "UnlinkedFromIncident")
        .await?;
    assert_eq!(off_alert.len(), 1, "{off_alert:?}");
    assert!(
        off_alert[0].0.starts_with("Unlinked from **[Incident #1]("),
        "{off_alert:?}"
    );
    let posts = world.sent_soon("chat.postMessage", posted + 2).await;
    assert!(
        posts[posted..]
            .iter()
            .map(words)
            .any(|said| said.to_lowercase().contains("unlinked")),
        "{posts:?}"
    );
    Ok(())
}

/// An incident declared from alerts tells of them once, in one entry that is the first line of
/// its feed (`createDeclaredFromAlertsFeedItem`), naming a private alert without its title; the
/// links themselves write no entry of their own on it, and each alert's feed says which incident
/// it was linked to.
#[tokio::test]
async fn an_incident_declared_from_alerts_tells_of_them_once() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (alert_severity, _) = world.seed_other_kinds().await?;
    let mut alerts = Vec::new();
    for (title, is_private) in [("Disk full", false), ("Payroll export failed", true)] {
        alerts.push(
            world
                .create(
                    "Alert",
                    json!({ "projectId": world.project, "title": title, "isPrivate": is_private, "alertSeverityId": alert_severity }),
                    json!({}),
                )
                .await?,
        );
    }
    let incident = world
        .create(
            "Incident",
            json!({ "projectId": world.project, "title": "Checkout down", "incidentSeverityId": world.severity }),
            json!({ "alertIdsToLink": alerts }),
        )
        .await?;

    let declared = world
        .entries(INCIDENT_FEED, &incident, "AlertLinked")
        .await?;
    assert_eq!(declared.len(), 1, "{declared:?}");
    let (said, color) = &declared[0];
    assert!(
        said.starts_with("🔗 Declared from 2 alerts:\n\n- **[Alert #1]("),
        "{said}"
    );
    assert!(said.contains(")**: Disk full\n- **[Alert #2]("), "{said}");
    assert!(said.ends_with(")** (private alert)"), "{said}");
    assert!(!said.contains("Payroll"), "{said}");
    assert_eq!(color, "#ffbf53");
    // The first line of its feed.
    let first: String = sqlx::query_scalar(
        r#"SELECT "incidentFeedEventType" FROM "IncidentFeed" WHERE "incidentId" = $1::uuid
           ORDER BY "postedAt", "createdAt" LIMIT 1"#,
    )
    .bind(&incident)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(first, "AlertLinked");
    for alert in &alerts {
        let on_alert = world.entries(ALERT_FEED, alert, "LinkedToIncident").await?;
        assert_eq!(on_alert.len(), 1, "{on_alert:?}");
        assert!(
            on_alert[0].0.ends_with(")**: Checkout down"),
            "{on_alert:?}"
        );
    }
    Ok(())
}

/// A new on-call policy opens the channel its rule asks for and posts its "On-Call Policy
/// Created" message there, after its feed says so in Node's words
/// (`OnCallDutyPolicyService.onCreateSuccess`, `createChannelsAndInviteUsersToChannels`).
#[tokio::test]
async fn an_on_call_policy_opens_its_channel_and_posts_its_created_message() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule_for(
            "On-Call Duty Policy",
            "Slack",
            json!({ "shouldCreateNewChannel": true }),
        )
        .await?;
    let policy = world
        .create(
            "OnCallDutyPolicy",
            json!({ "projectId": world.project, "name": "Payments primary", "description": "Pages the payments team" }),
            json!({}),
        )
        .await?;
    let said: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "OnCallDutyPolicyFeed"
           WHERE "onCallDutyPolicyId" = $1::uuid
             AND "onCallDutyPolicyFeedEventType" = 'OnCallDutyPolicyCreated'"#,
    )
    .bind(&policy)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].starts_with("#### 📞 On-Call Policy Created:\n\n**Payments primary**:"),
        "{said:?}"
    );
    assert!(said[0].contains("Pages the payments team"), "{said:?}");
    assert!(
        world.sent("chat.postMessage").is_empty(),
        "nothing is posted before the channel"
    );

    world.run_follow_up(&policy).await?;
    let created = world.sent("conversations.create");
    assert_eq!(created.len(), 1, "{created:?}");
    let posts = world.sent_soon("chat.postMessage", 1).await;
    assert!(
        posts.iter().map(words).any(
            |said| said.contains("On-Call Policy Created") && said.contains("Payments primary")
        ),
        "{posts:?}"
    );
    Ok(())
}

/// A person creating an on-call policy is made its owner before its follow-up job is released
/// (`PgService::auto_owner_on_create` -> `PolicyHooks::after_create_owners`, #14706), so a Slack
/// rule filtering on `On-Call Policy Owner` matches the creator, opens the channel, posts
/// "On-Call Policy Created" once before any held update, and invites the creator.
#[tokio::test]
async fn an_on_call_policy_made_by_a_person_matches_a_rule_on_its_creator_owner_and_posts_once(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let ana = world.person("ana", "U_ANA").await?;
    world
        .rule_for(
            "On-Call Duty Policy",
            "Slack",
            json!({
                "filterCondition": "All",
                "filters": [{
                    "checkOn": "On-Call Policy Owner",
                    "conditionType": "Contains Any",
                    "value": [ana.to_string()],
                }],
                "shouldCreateNewChannel": true,
                "shouldInviteOwnersToNewChannel": true,
            }),
        )
        .await?;

    let mut props = InteractionProps::for_user(ana.to_string(), Some(world.project.to_string()));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        world.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let table = find_table("OnCallDutyPolicy").ok_or("no OnCallDutyPolicy table")?;
    let created = world
        .service
        .create_with(
            table,
            CreateBy::new(
                json!({
                    "projectId": world.project,
                    "name": "Creator owned policy",
                    "description": "Created by Ana"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                props,
            ),
        )
        .await?;
    let policy = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_string();

    // Creator was added as owner before the follow-up job is released.
    let owners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "OnCallDutyPolicyOwnerUser"
           WHERE "onCallDutyPolicyId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&policy)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(owners, vec![ana], "creator should already be an owner");

    // Nothing was posted before the follow-up opens the channel and sends the Created card.
    assert!(
        world.sent("chat.postMessage").is_empty(),
        "nothing is posted before the follow-up"
    );

    // Exactly one RecordCreatedFollowUp job was queued for this policy.
    let queued: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs"
           WHERE "queue" = 'RecordCreatedFollowUp'
             AND "payload"->>'jobName' = 'RecordCreatedFollowUp'
             AND "payload"->'data'->>'recordId' ILIKE $1"#,
    )
    .bind(&policy)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(queued, 1, "expected exactly one RecordCreatedFollowUp job");

    world.run_follow_up(&policy).await?;

    let created_channels = world.sent("conversations.create");
    assert_eq!(created_channels.len(), 1, "{created_channels:?}");
    let posts = world.sent_soon("chat.postMessage", 1).await;
    let created_posts: Vec<_> = posts
        .iter()
        .filter(|post| {
            let text = words(post);
            text.contains("On-Call Policy Created") && text.contains("Creator owned policy")
        })
        .collect();
    assert_eq!(
        created_posts.len(),
        1,
        "On-Call Policy Created must be posted once: {posts:?}"
    );
    let first = words(&posts[0]);
    assert!(
        first.contains("On-Call Policy Created") && first.contains("Creator owned policy"),
        "Created card must be first: {first}"
    );
    let invites = world.sent_soon("conversations.invite", 1).await;
    assert!(
        invites
            .iter()
            .any(|call| call["users"].as_str().unwrap_or_default().contains("U_ANA")),
        "creator should be invited as owner: {invites:?}"
    );
    Ok(())
}

/// Regression for an Owned-scoped creator creating an `OnCallDutyPolicy`: `make_creator_owner_or_undo`
/// inserts `OnCallDutyPolicyOwnerUser` right after the INSERT (before `on_create_success`). Because
/// `PolicyHooks::on_create_permitted` writes the held `RecordCreatedFollowUp` job with the INSERT,
/// the creator-owner workspace message waits in `ou_jobs.payload->'held'` until `"On-Call Policy Created"`
/// is posted first.
#[tokio::test]
async fn an_on_call_policy_made_by_an_owned_scoped_creator_holds_owner_message_until_created_card(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let ana = world.person("ana", "U_ANA").await?;
    world
        .rule_for(
            "On-Call Duty Policy",
            "Slack",
            json!({
                "shouldCreateNewChannel": true,
                "shouldInviteOwnersToNewChannel": true,
            }),
        )
        .await?;

    let mut props = InteractionProps::for_user(ana.to_string(), Some(world.project.to_string()));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        world.project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember").with_scope(PermissionScope::Owned)
            ],
            is_sso_sign_in_awaited: false,
        },
    );
    let table = find_table("OnCallDutyPolicy").ok_or("no OnCallDutyPolicy table")?;
    let created = world
        .service
        .create_with(
            table,
            CreateBy::new(
                json!({
                    "projectId": world.project,
                    "name": "Owned scoped policy",
                    "description": "Created by owned-scoped Ana"
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
                props,
            ),
        )
        .await?;
    let policy = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no id")?
        .to_string();

    // The creator's owner row was written before on_create_success, and its workspace message
    // must have been held in the RecordCreatedFollowUp job created with the INSERT.
    let key = record_created_follow_up_key(&WorkspaceRecord::new(
        world.project.to_string(),
        WorkspaceEventType::OnCallDutyPolicy,
        &policy,
    ))
    .ok_or("no follow-up key")?;
    let held_count: i32 = sqlx::query_scalar(
        r#"SELECT COALESCE(jsonb_array_length("payload"->'held'), 0)
           FROM "ou_jobs"
           WHERE "queue" = $1 AND "idempotency_key" = $2 AND "status" IN ('queued', 'running')"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&key)
    .fetch_one(&world.pool)
    .await?;
    assert!(
        held_count >= 1,
        "creator-owner message must be held in ou_jobs before follow-up runs (held_count={held_count})"
    );
    assert!(
        world.sent("chat.postMessage").is_empty(),
        "nothing may be posted before On-Call Policy Created"
    );

    world.run_follow_up(&policy).await?;
    let posts = world.sent_soon("chat.postMessage", 2).await;
    assert!(
        posts.len() >= 2,
        "expected Created card and held owner post: {posts:?}"
    );
    let first = words(&posts[0]);
    assert!(
        first.contains("On-Call Policy Created") && first.contains("Owned scoped policy"),
        "On-Call Policy Created must be posted first: {first}"
    );
    assert!(
        posts[1..]
            .iter()
            .map(words)
            .any(|text| text.contains("owner")),
        "held owner message must follow On-Call Policy Created: {posts:?}"
    );
    Ok(())
}

/// A new monitor opens the channel its rule asks for and posts "Monitor Created" there first,
/// naming the label its label rule gave it, then the owners its create and its owner rule added,
/// each as its feed says it in Node's words; an edit of its name by a person is told in its feed
/// and its channel too, and one that writes back what it holds is not; deleted, it tells its
/// channel so and archives it, as its rule asks (`MonitorService.onCreateSuccess`,
/// `handleWorkspaceOperationsAsync`, `onUpdateSuccess`, `onBeforeDelete`).
#[tokio::test]
async fn a_monitor_opens_its_channel_and_is_told_there_when_it_is_created_and_edited() -> TestResult
{
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule_for(
            "Monitor",
            "Slack",
            json!({ "shouldCreateNewChannel": true, "archiveChannelAutomatically": true }),
        )
        .await?;
    world.seed_monitor_status().await?;
    let ana = world.person("ana", "U_ANA").await?;
    let rules = rules_for_every_new(&world.pool, &world.project.to_string(), "Monitor").await?;
    let label = rules.label.clone().ok_or("no label")?;
    let label_name: String =
        sqlx::query_scalar(r#"SELECT "name" FROM "Label" WHERE "_id" = $1::uuid"#)
            .bind(&label)
            .fetch_one(&world.pool)
            .await?;

    let monitor = world
        .create(
            "Monitor",
            json!({
                "projectId": world.project, "name": "Checkout API",
                "description": "Checks the checkout", "monitorType": "Manual",
            }),
            json!({ "ownerUsers": [ana] }),
        )
        .await?;
    let said = world
        .entries(MONITOR_FEED, &monitor, "MonitorCreated")
        .await?;
    assert_eq!(said.len(), 1, "{said:?}");
    let (created_entry, color) = &said[0];
    assert!(
        created_entry
            .starts_with("#### 🌎 Monitor Created:\n\n**Checkout API**:\n\nChecks the checkout"),
        "{created_entry}"
    );
    assert!(
        created_entry.contains("➡️ **Monitor Status**: Operational")
            && created_entry.contains("⚙️ **Monitor Type**: Manual")
            && created_entry.contains(&label_name),
        "{created_entry}"
    );
    let (labels, owners) = ruled(&world.pool, "Monitor", &monitor).await?;
    assert_eq!(labels, std::slice::from_ref(&label));
    assert!(
        owners.iter().any(|(owner, _)| *owner == rules.owner),
        "{owners:?}"
    );
    assert_eq!(color, "#22c55e");
    assert!(
        world.sent("chat.postMessage").is_empty(),
        "nothing is posted before its channel and its Created message"
    );

    world.run_follow_up(&monitor).await?;
    let created = world.sent("conversations.create");
    assert_eq!(created.len(), 1, "{created:?}");
    assert_eq!(created[0]["name"], "checkoutapi");
    let posts = world.sent_soon("chat.postMessage", 3).await;
    assert!(posts.len() >= 3, "{posts:?}");
    let created_channel = posts[0]["channel"].clone();
    // "Monitor Created" first, the owners its create and its owner rule added after it.
    let first = words(&posts[0]);
    assert!(
        first.contains("Monitor Created")
            && first.contains("Checkout API")
            && first.contains(&label_name),
        "{first}"
    );
    let owners_told = posts[1..]
        .iter()
        .filter(|post| words(post).contains("as the owner"))
        .count();
    assert_eq!(owners_told, 2, "{posts:?}");

    // Ana renames it: its feed and its channel are told, opening with her.
    let before = posts.len();
    world
        .update_as(
            "Monitor",
            &monitor,
            json!({ "name": "Checkout API v2" }),
            ana,
        )
        .await?;
    let said = world
        .entries(MONITOR_FEED, &monitor, "MonitorUpdated")
        .await?;
    assert_eq!(said.len(), 1, "{said:?}");
    let (updated_entry, color) = &said[0];
    assert!(
        updated_entry.starts_with(&format!(
            "✏️ Updated Monitor **[Checkout API v2](https://ou.test/dashboard/{}/monitors/{monitor})**.",
            world.project
        )),
        "{updated_entry}"
    );
    assert!(
        updated_entry.ends_with("\n\n**Name**:\n\nCheckout API v2"),
        "{updated_entry}"
    );
    assert_eq!(color, "#6b7280");
    let posts = world.sent_soon("chat.postMessage", before + 1).await;
    assert!(
        posts[before..]
            .iter()
            .any(|post| words(post).contains("updated Monitor") && words(post).contains("v2")),
        "{posts:?}"
    );

    // Writing back what it holds, as its Details card does, says nothing.
    world
        .update_as(
            "Monitor",
            &monitor,
            json!({ "name": "Checkout API v2", "description": "Checks the checkout\n" }),
            ana,
        )
        .await?;
    let said = world
        .entries(MONITOR_FEED, &monitor, "MonitorUpdated")
        .await?;
    assert_eq!(said.len(), 1, "{said:?}");

    // Deleted, it tells its channel so and archives it.
    let before = world.sent("chat.postMessage").len();
    world.delete_as("Monitor", &monitor, ana).await?;
    let posts = world.sent_soon("chat.postMessage", before + 1).await;
    assert!(
        posts[before..]
            .iter()
            .any(|post| words(post).contains("This monitor is deleted")),
        "{posts:?}"
    );
    let archived = world.sent_soon("conversations.archive", 1).await;
    assert_eq!(archived.len(), 1, "{archived:?}");
    assert_eq!(archived[0]["channel"], created_channel);
    Ok(())
}

/// A new on-call policy takes its project's label and owner rules before its "On-Call Policy
/// Created" entry is written, which names the label a rule gave it, as
/// `OnCallDutyPolicyService.onCreateSuccess` applied them before announcing the policy (#14664).
#[tokio::test]
async fn an_on_call_policys_rules_are_applied_before_it_is_announced() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project.to_string();
    let rules = rules_for_every_new(&world.pool, &project, "OnCallDutyPolicy").await?;
    let label = rules.label.clone().ok_or("no label")?;
    let label_name: String =
        sqlx::query_scalar(r#"SELECT "name" FROM "Label" WHERE "_id" = $1::uuid"#)
            .bind(&label)
            .fetch_one(&world.pool)
            .await?;
    let policy = world
        .create(
            "OnCallDutyPolicy",
            json!({ "projectId": world.project, "name": "Payments primary" }),
            json!({}),
        )
        .await?;
    assert_eq!(
        ruled(&world.pool, "OnCallDutyPolicy", &policy).await?,
        took(&rules)
    );
    let said: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "OnCallDutyPolicyFeed"
           WHERE "onCallDutyPolicyId" = $1::uuid
             AND "onCallDutyPolicyFeedEventType" = 'OnCallDutyPolicyCreated'"#,
    )
    .bind(&policy)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&label_name), "{said:?}");
    Ok(())
}

/// Somebody and a team added to an on-call policy's escalation rule, and somebody taken off it
/// again, are told in the policy's feed in Node's words, which keep the rule and its order, and in
/// its channel, which hears who or what and the policy, opening with who made the change
/// (`OnCallDutyPolicyEscalationRuleUserService`, `OnCallDutyPolicyEscalationRuleTeamService`).
#[tokio::test]
async fn who_is_added_to_and_taken_off_an_escalation_rule_is_told_in_the_policys_channel(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule_for(
            "On-Call Duty Policy",
            "Slack",
            json!({ "shouldCreateNewChannel": true }),
        )
        .await?;
    let ana = world.person("ana", "U_ANA").await?;
    let bob = world.person("bob", "U_BOB").await?;
    let policy = world
        .create(
            "OnCallDutyPolicy",
            json!({ "projectId": world.project, "name": "Payments primary" }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&policy).await?;
    let rule = world
        .create(
            "OnCallDutyPolicyEscalationRule",
            json!({
                "projectId": world.project, "onCallDutyPolicyId": policy, "name": "Level 1",
                "order": 1, "escalateAfterInMinutes": 30,
            }),
            json!({}),
        )
        .await?;
    let link = format!(
        "https://ou.test/dashboard/{}/on-call-duty/policies/{policy}",
        world.project
    );
    let lines = |posts: &[Value]| -> Vec<String> {
        posts
            .iter()
            .map(words)
            .filter(|said| said.contains("on-call policy"))
            .collect()
    };

    // Ana puts Bob on the rule.
    let row = world
        .create_as(
            "OnCallDutyPolicyEscalationRuleUser",
            json!({
                "projectId": world.project, "onCallDutyPolicyId": policy,
                "onCallDutyPolicyEscalationRuleId": rule, "userId": bob,
            }),
            ana,
        )
        .await?;
    let said = world.entries(POLICY_FEED, &policy, "UserAdded").await?;
    assert_eq!(said.len(), 1, "{said:?}");
    let (entry, color) = &said[0];
    assert!(entry.starts_with("👨🏻‍💻 Added **[bob]("), "{entry}");
    assert!(
        entry.ends_with(&format!(
            ")** to the [On-Call Policy Payments primary]({link}) escalation rule **Level 1** with order **1**."
        )),
        "{entry}"
    );
    assert_eq!(color, "#6b7280");
    let posts = world.sent_soon("chat.postMessage", 2).await;
    let told = lines(&posts);
    assert_eq!(told.len(), 1, "{posts:?}");
    assert!(
        told[0].contains("added")
            && told[0].contains("bob")
            && told[0].contains("Payments primary"),
        "{told:?}"
    );
    assert!(
        !told[0].contains("Level 1"),
        "the channel hears no rule: {told:?}"
    );

    // Ana puts a team on it.
    let team = Uuid::new_v4();
    world
        .execute(format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{team}', 1, '{}', 'SRE', '{team}')"#,
            world.project
        ))
        .await?;
    world
        .create_as(
            "OnCallDutyPolicyEscalationRuleTeam",
            json!({
                "projectId": world.project, "onCallDutyPolicyId": policy,
                "onCallDutyPolicyEscalationRuleId": rule, "teamId": team,
            }),
            ana,
        )
        .await?;
    let said = world.entries(POLICY_FEED, &policy, "TeamAdded").await?;
    assert_eq!(
        said,
        [(
            format!("👨🏻‍👩🏻‍👦🏻 Added team **SRE** from the [On-Call Policy Payments primary]({link}) escalation rule **Level 1** with order **1**."),
            "#6b7280".to_string(),
        )]
    );
    let posts = world.sent_soon("chat.postMessage", posts.len() + 1).await;
    assert!(
        lines(&posts)
            .iter()
            .any(|said| said.contains("added team") && said.contains("SRE")),
        "{posts:?}"
    );

    // Ana takes Bob off it.
    let before = posts.len();
    world
        .delete_as("OnCallDutyPolicyEscalationRuleUser", &row, ana)
        .await?;
    let said = world.entries(POLICY_FEED, &policy, "UserRemoved").await?;
    assert_eq!(said.len(), 1, "{said:?}");
    let (entry, color) = &said[0];
    assert!(
        entry.starts_with("👨🏻‍💻 Removed **[bob](")
            && entry.ends_with(&format!(
                ")** from the [On-Call Policy Payments primary]({link}) for escalation rule Level 1 with order 1."
            )),
        "{entry}"
    );
    assert_eq!(color, "#ef4444");
    let posts = world.sent_soon("chat.postMessage", before + 1).await;
    assert!(
        lines(&posts[before..])
            .iter()
            .any(|said| said.contains("removed") && said.contains("bob")),
        "{posts:?}"
    );
    Ok(())
}

/// A new monitor's first status is filed right under "Monitor Created" in its feed and posted
/// right after it in its channel, by its status's follow-up job; a status a person sets later is
/// filed and posted the same way, opening with them (`MonitorService.onCreateSuccess`'s
/// `changeMonitorStatus`, `MonitorStatusTimelineService.createStatusChangeFeedItem`).
#[tokio::test]
async fn a_monitors_first_status_is_posted_right_after_it_is_announced_and_its_changes_after_it(
) -> TestResult {
    let Some(world) = World::with_monitor_status_hooks().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule_for(
            "Monitor",
            "Slack",
            json!({ "shouldCreateNewChannel": true }),
        )
        .await?;
    world.seed_monitor_status().await?;
    let down = Uuid::new_v4();
    world
        .execute(format!(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color",
                   "priority", "isOperationalState", "isOfflineState")
               VALUES ('{down}', 1, '{}', 'Offline', 'offline', '#ef4444', 2, FALSE, TRUE)"#,
            world.project
        ))
        .await?;
    let ana = world.person("ana", "U_ANA").await?;
    let monitor = world
        .create(
            "Monitor",
            json!({ "projectId": world.project, "name": "Checkout API", "monitorType": "Manual" }),
            json!({}),
        )
        .await?;
    let link = format!(
        "https://ou.test/dashboard/{}/monitors/{monitor}",
        world.project
    );

    // Its first status's job runs before its channel is open: what it posts waits for it.
    assert_eq!(world.run_status_follow_ups(&monitor).await?, 1);
    let said = world
        .entries(MONITOR_FEED, &monitor, "MonitorStatusChanged")
        .await?;
    assert_eq!(
        said,
        [(
            format!("🟢 Changed Monitor **[Checkout API]({link}) State** to **Operational**"),
            "#22c55e".to_string(),
        )]
    );
    assert!(
        world.sent("chat.postMessage").is_empty(),
        "nothing is posted before its channel and its Created message"
    );

    world.run_follow_up(&monitor).await?;
    let posts = world.sent_soon("chat.postMessage", 2).await;
    assert!(posts.len() >= 2, "{posts:?}");
    assert!(words(&posts[0]).contains("Monitor Created"), "{posts:?}");
    let first_status = words(&posts[1]);
    assert!(
        first_status.contains("Changed Monitor") && first_status.contains("Operational"),
        "{first_status}"
    );

    // Ana marks it offline: the change is filed and posted, opening with her.
    let before = posts.len();
    world
        .create_as(
            "MonitorStatusTimeline",
            json!({ "projectId": world.project, "monitorId": monitor, "monitorStatusId": down }),
            ana,
        )
        .await?;
    assert_eq!(world.run_status_follow_ups(&monitor).await?, 1);
    let said = world
        .entries(MONITOR_FEED, &monitor, "MonitorStatusChanged")
        .await?;
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(
        said[1],
        (
            format!("🔴 Changed Monitor **[Checkout API]({link}) State** to **Offline**"),
            "#ef4444".to_string(),
        )
    );
    let posts = world.sent_soon("chat.postMessage", before + 1).await;
    let offline = posts[before..]
        .iter()
        .map(words)
        .find(|said| said.contains("Offline"))
        .ok_or("the change was not posted")?;
    assert!(offline.contains("changed Monitor"), "{offline}");
    Ok(())
}

// ------------------------------------------------------------ video calls (#14887)

impl World {
    /// An incident whose Slack and Microsoft Teams channels are open, its Created card posted in
    /// them, with Bob, who connected his Slack account: the incident's id, and Bob's.
    async fn incident_in_its_channels(&self) -> TestResult<(String, Uuid)> {
        self.connect("Slack").await?;
        self.connect("MicrosoftTeams").await?;
        self.rule("Slack", json!({ "shouldCreateNewChannel": true }))
            .await?;
        self.rule(
            "MicrosoftTeams",
            json!({ "shouldCreateNewChannel": true, "existingTeam": TEAM, "teamToCreateChannelIn": TEAM }),
        )
        .await?;
        let bob = self.person("bob", "U_BOB").await?;
        let incident = self
            .create(
                "Incident",
                json!({ "projectId": self.project, "title": "Checkout down", "incidentSeverityId": self.severity }),
                json!({}),
            )
            .await?;
        self.run_follow_up(&incident).await?;
        self.sent_soon("chat.postMessage", 1).await;
        self.sent_soon("/activities", 1).await;
        Ok((incident, bob))
    }

    /// The call's provider, link, title and the meeting its provider knows it by.
    async fn call_row(&self, table: &str, id: &str) -> TestResult<[Option<String>; 4]> {
        let (provider, join_url, title, meeting): (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "provider", "joinUrl", "title", "externalMeetingId" FROM "{table}"
               WHERE "_id" = $1::uuid"#
        )))
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok([provider, join_url, title, meeting])
    }

    /// Who the feed's entries of `event_type` name as their author, oldest first.
    async fn authors(
        &self,
        (feed, column, type_column): (&str, &str, &str),
        record: &str,
        event_type: &str,
    ) -> TestResult<Vec<Option<Uuid>>> {
        Ok(sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "userId" FROM "{feed}"
               WHERE "{column}" = $1::uuid AND "{type_column}" = $2 ORDER BY "createdAt", "_id""#
        )))
        .bind(record)
        .bind(event_type)
        .fetch_all(&self.pool)
        .await?)
    }

    /// What the call's entries say beside, folded away.
    async fn more_information(&self, record: &str) -> TestResult<Vec<Option<String>>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "moreInformationInMarkdown" FROM "IncidentFeed"
               WHERE "incidentId" = $1::uuid AND "incidentFeedEventType" = 'VideoCallStarted'
               ORDER BY "createdAt", "_id""#,
        )
        .bind(record)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The incident's page.
    fn incident_link(&self, incident: &str) -> String {
        format!(
            "https://ou.test/dashboard/{}/incidents/{incident}",
            self.project
        )
    }

    /// The messages posted with a Join call button opening `link`, in Slack and in Microsoft
    /// Teams, once there is one in each, which is done in the background.
    async fn posted_with_join_button(&self, link: &str) -> (Vec<Value>, Vec<Value>) {
        for _ in 0..200 {
            let (slack, teams) = self.posts_with_join_button(link);
            if !slack.is_empty() && !teams.is_empty() {
                return (slack, teams);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        self.posts_with_join_button(link)
    }

    /// The first Slack message `matches`, once there is one, which is posted in the background.
    async fn slack_post_soon(&self, matches: impl Fn(&Value) -> bool) -> Option<Value> {
        for _ in 0..200 {
            let found = self.sent("chat.postMessage").into_iter().find(&matches);
            if found.is_some() {
                return found;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        None
    }

    fn posts_with_join_button(&self, link: &str) -> (Vec<Value>, Vec<Value>) {
        let has_button = |body: &Value| body.to_string().contains(link);
        let slack: Vec<Value> = self
            .sent("chat.postMessage")
            .into_iter()
            .filter(|post| {
                post["blocks"].as_array().is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block["type"] == "actions"
                            && block["elements"].as_array().is_some_and(|buttons| {
                                buttons.iter().any(|button| {
                                    button["url"] == link && button["action_id"] == "JoinVideoCall"
                                })
                            })
                    })
                })
            })
            .collect();
        let teams: Vec<Value> = self
            .sent("/activities")
            .into_iter()
            .filter(|activity| {
                has_button(activity) && activity.to_string().contains("Action.OpenUrl")
            })
            .collect();
        (slack, teams)
    }
}

#[tokio::test]
async fn a_link_a_person_adds_to_an_incident_is_told_in_its_channels_with_its_join_button(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (incident, bob) = world.incident_in_its_channels().await?;

    // Bob pastes a link of his own: whatever its host, it is the link he gave.
    let call = world
        .create_as(
            "IncidentVideoCall",
            json!({
                "projectId": world.project, "incidentId": incident,
                "joinUrl": " https://us02web.zoom.us/j/555 ", "title": " War \n room ",
            }),
            bob,
        )
        .await?;
    assert_eq!(
        world.call_row("IncidentVideoCall", &call).await?,
        [
            Some("CustomLink".to_string()),
            Some("https://us02web.zoom.us/j/555".to_string()),
            Some("War room".to_string()),
            None,
        ]
    );

    // The incident's feed says it, by Bob, in green, with the link to join it.
    let link = world.incident_link(&incident);
    assert_eq!(
        world
            .entries(INCIDENT_FEED, &incident, "VideoCallStarted")
            .await?,
        vec![(
            format!("📞 added a **War room** video call to [Incident #1]({link}).\n\n**[Join the call](https://us02web.zoom.us/j/555)**"),
            "#22c55e".to_string(),
        )]
    );
    assert_eq!(
        world
            .authors(INCIDENT_FEED, &incident, "VideoCallStarted")
            .await?,
        vec![Some(bob)]
    );
    assert_eq!(world.more_information(&incident).await?, vec![None]);

    // And so does each of its channels, opening with Bob, with the Join call button under it.
    let (slack, teams) = world
        .posted_with_join_button("https://us02web.zoom.us/j/555")
        .await;
    assert_eq!(slack.len(), 1, "{:?}", world.sent("chat.postMessage"));
    assert_eq!(slack[0]["channel"], "C1");
    let said = words(&slack[0]);
    assert!(said.contains("U_BOB") || said.contains("bob"), "{said}");
    assert!(said.contains("added a *War room* video call"), "{said}");
    let button = &slack[0]["blocks"]
        .as_array()
        .and_then(|blocks| blocks.iter().find(|block| block["type"] == "actions"))
        .ok_or("no button")?["elements"][0];
    assert_eq!(button["text"]["text"], "📞 Join call");
    assert_eq!(teams.len(), 1, "{:?}", world.sent("/activities"));
    assert!(
        teams[0].to_string().contains("📞 Join call"),
        "{}",
        teams[0]
    );

    // A link that is not https is refused, and so is a provider's meeting named without the
    // connection that starts it.
    for (call, refusal) in [
        (
            json!({ "joinUrl": "http://meet.jit.si/war-room" }),
            "Join link must be an https link.",
        ),
        (
            json!({ "joinUrl": "https://zoom.us/j/1", "provider": "Zoom" }),
            "pick one of the project's video call connections",
        ),
    ] {
        let mut row = call;
        row["projectId"] = json!(world.project);
        row["incidentId"] = json!(incident);
        let refused = world.create_as("IncidentVideoCall", row, bob).await;
        let error = refused
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(error.contains(refusal), "{error}");
    }
    assert_eq!(
        world
            .entries(INCIDENT_FEED, &incident, "VideoCallStarted")
            .await?
            .len(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_rules_call_is_told_as_the_rules_and_a_huddle_is_its_slack_channels() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (incident, bob) = world.incident_in_its_channels().await?;
    world
        .execute(format!(
            r#"UPDATE "WorkspaceProjectAuthToken" SET "miscData" = "miscData" || '{{"teamId": "TACME"}}'
               WHERE "projectId" = '{}' AND "workspaceType" = 'Slack'"#,
            world.project
        ))
        .await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(world.project)
    .fetch_one(&world.pool)
    .await?;
    let bridge = world
        .create(
            "VideoCallConnection",
            json!({
                "projectId": world.project, "name": "Incident bridge", "provider": "CustomLink",
                "authMethod": "AppCredentials", "config": { "joinUrl": "https://bridge.acme.test/war" },
                "secrets": "{}",
            }),
            json!({}),
        )
        .await?;

    // The rule's call, OneUptime's own write: the standing link of the project's bridge.
    let call = world
        .create(
            "IncidentVideoCall",
            json!({
                "projectId": world.project, "incidentId": incident,
                "videoCallConnectionId": bridge, "workspaceNotificationRuleId": rule,
            }),
            json!({}),
        )
        .await?;
    assert_eq!(
        world.call_row("IncidentVideoCall", &call).await?[..2],
        [
            Some("CustomLink".to_string()),
            Some("https://bridge.acme.test/war".to_string()),
        ]
    );
    let link = world.incident_link(&incident);
    let said = world
        .entries(INCIDENT_FEED, &incident, "VideoCallStarted")
        .await?;
    assert_eq!(
        said[0].0,
        format!("📞 A **Incident bridge** video call was added to [Incident #1]({link}).\n\n**[Join the call](https://bridge.acme.test/war)**")
    );
    assert_eq!(
        world.more_information(&incident).await?,
        vec![Some(
            "Started by the **War room** workspace notification rule.".to_string()
        )]
    );
    assert_eq!(
        world
            .authors(INCIDENT_FEED, &incident, "VideoCallStarted")
            .await?,
        vec![None]
    );
    let (slack, _) = world
        .posted_with_join_button("https://bridge.acme.test/war")
        .await;
    assert_eq!(slack.len(), 1, "{:?}", world.sent("chat.postMessage"));
    let said = words(&slack[0]);
    assert!(
        said.contains("A *Incident bridge* video call was added"),
        "{said}"
    );
    assert!(!said.contains("U_BOB"), "{said}");

    // Bob opens the huddle: the one of the incident's own Slack channel, whatever link he sends.
    let huddle = world
        .create_as(
            "IncidentVideoCall",
            json!({
                "projectId": world.project, "incidentId": incident, "provider": "SlackHuddle",
                "joinUrl": "https://evil.example/huddle",
            }),
            bob,
        )
        .await?;
    let huddle_link = "https://app.slack.com/huddle/TACME/C1";
    assert_eq!(
        world.call_row("IncidentVideoCall", &huddle).await?,
        [
            Some("SlackHuddle".to_string()),
            Some(huddle_link.to_string()),
            Some("Slack huddle".to_string()),
            Some("C1".to_string()),
        ]
    );
    let said = world
        .entries(INCIDENT_FEED, &incident, "VideoCallStarted")
        .await?;
    assert_eq!(said.len(), 2);
    assert_eq!(
        said[1].0,
        format!("🎧 opened the **Slack huddle** of [Incident #1]({link})'s Slack channel. Opening the link starts the huddle, or joins it when it is running.\n\n**[Join the huddle]({huddle_link})**")
    );
    let (slack, teams) = world.posted_with_join_button(huddle_link).await;
    assert_eq!(teams.len(), 1, "{:?}", world.sent("/activities"));
    assert_eq!(slack.len(), 1);
    assert!(
        slack[0].to_string().contains("🎧 Join huddle"),
        "{}",
        slack[0]
    );
    Ok(())
}

#[tokio::test]
async fn a_recorded_zoom_meeting_says_so_and_an_alerts_call_is_told_in_the_alerts_channel(
) -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (incident, bob) = world.incident_in_its_channels().await?;
    world
        .execute(format!(
            r#"UPDATE "Project" SET "recordAndTranscribeIncidentCalls" = TRUE WHERE "_id" = '{}'"#,
            world.project
        ))
        .await?;
    let secrets = json!({
        "accessToken": "the-token", "refreshToken": "refresh",
        "accessTokenExpiresAt": (chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339(),
    });
    let zoom = world
        .create(
            "VideoCallConnection",
            json!({
                "projectId": world.project, "name": "Zoom", "provider": "Zoom",
                "authMethod": "OAuth", "connectedAccountId": "zoom-1", "config": {},
                "secrets": secrets.to_string(),
            }),
            json!({}),
        )
        .await?;

    let call = world
        .create_as(
            "IncidentVideoCall",
            json!({ "projectId": world.project, "incidentId": incident, "videoCallConnectionId": zoom }),
            bob,
        )
        .await?;
    assert_eq!(
        world.call_row("IncidentVideoCall", &call).await?[..2],
        [
            Some("Zoom".to_string()),
            Some("https://zoom.us/j/812".to_string()),
        ]
    );
    let link = world.incident_link(&incident);
    let said = world
        .entries(INCIDENT_FEED, &incident, "VideoCallStarted")
        .await?;
    assert_eq!(
        said[0].0,
        format!("📞 started a **Zoom meeting** for [Incident #1]({link}).\n\n⏺️ Zoom records and transcribes this call. OneUptime adds its transcript to the incident once the call is over.\n\n**[Join the call](https://zoom.us/j/812)**")
    );
    assert_eq!(
        world.more_information(&incident).await?,
        vec![Some(
            "Created with the **Zoom** video call connection.".to_string()
        )]
    );

    // An alert's call is told in the alert's feed and channel; an alert's call is never recorded.
    let (alert_severity, _) = world.seed_other_kinds().await?;
    world
        .rule_for("Alert", "Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    let alert = world
        .create(
            "Alert",
            json!({ "projectId": world.project, "title": "Disk full", "alertSeverityId": alert_severity }),
            json!({}),
        )
        .await?;
    world.run_follow_up(&alert).await?;
    world
        .create_as(
            "AlertVideoCall",
            json!({ "projectId": world.project, "alertId": alert, "videoCallConnectionId": zoom }),
            bob,
        )
        .await?;
    let alert_link = format!("https://ou.test/dashboard/{}/alerts/{alert}", world.project);
    assert_eq!(
        world.entries(ALERT_FEED, &alert, "VideoCallStarted").await?,
        vec![(
            format!("📞 started a **Zoom meeting** for [Alert #1]({alert_link}).\n\n**[Join the call](https://zoom.us/j/812)**"),
            "#22c55e".to_string(),
        )]
    );
    assert_eq!(
        world
            .authors(ALERT_FEED, &alert, "VideoCallStarted")
            .await?,
        vec![Some(bob)]
    );
    let told = world
        .slack_post_soon(|post| {
            post.to_string().contains("JoinVideoCall") && words(post).contains("Alert #1")
        })
        .await
        .ok_or("the alert's call was not posted")?;
    let alert_channel = world
        .sent("chat.postMessage")
        .iter()
        .find(|post| words(post).contains("Disk full"))
        .map(|post| post["channel"].clone())
        .ok_or("the alert's Created card")?;
    assert_eq!(told["channel"], alert_channel);
    assert_ne!(alert_channel, "C1", "the alert has a channel of its own");
    Ok(())
}

#[tokio::test]
async fn a_deleted_incident_call_takes_back_what_was_read_in_its_transcript() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (incident, bob) = world.incident_in_its_channels().await?;
    let project = world.project;
    // A call whose transcript OneUptime AI read: the reading is in the feed and in Slack.
    let (call, reading, quiet) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    world
        .execute(format!(
            r#"INSERT INTO "IncidentFeed" ("_id", "version", "projectId", "incidentId",
                   "incidentFeedEventType", "feedInfoInMarkdown", "displayColor", "postedAt")
               VALUES ('{reading}', 1, '{project}', '{incident}', 'VideoCallSummary',
                       'What OneUptime AI read', '#6366f1', now())"#
        ))
        .await?;
    let posts = json!({ "posts": [{
        "feedId": reading.to_string(), "postedAt": "2026-12-19T08:00:00.000Z",
        "messages": [{ "workspaceType": "Slack", "channelId": "C1", "messageId": "77.1" }],
    }] });
    for (id, transcript) in [(call, true), (quiet, false)] {
        let transcript = if transcript {
            format!(
                r#"'00:00:05	Priya	The pool is full.', now(), '{{"version":1,"summary":"Pool"}}', 'Ready', '{posts}'"#
            )
        } else {
            "NULL, NULL, NULL, NULL, NULL".to_string()
        };
        world
            .execute(format!(
                r#"INSERT INTO "IncidentVideoCall" ("_id", "version", "projectId", "incidentId",
                       "provider", "joinUrl", "transcript", "transcriptAddedAt", "callSummary",
                       "callSummaryStatus", "callSummaryPosts")
                   VALUES ('{id}', 1, '{project}', '{incident}', 'Zoom', 'https://zoom.us/j/9',
                           {transcript})"#
            ))
            .await?;
    }

    // Bob deletes it, as the Dashboard does.
    world
        .delete_as("IncidentVideoCall", &call.to_string(), bob)
        .await?;

    let left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(reading)
    .fetch_one(&world.pool)
    .await?;
    assert_eq!(left, 0, "the reading's entry is deleted");
    let deleted = world.sent_soon("chat.delete", 1).await;
    assert_eq!(deleted.len(), 1, "{deleted:?}");
    assert_eq!(deleted[0]["channel"], "C1");
    assert_eq!(deleted[0]["ts"], "77.1");
    let removed = world
        .entries(INCIDENT_FEED, &incident, "VideoCallTranscriptRemoved")
        .await?;
    assert_eq!(
        removed,
        vec![(
            "🗑️ removed the **Zoom meeting**, with its transcript and what OneUptime AI read in it."
                .to_string(),
            "#6b7280".to_string(),
        )]
    );
    assert_eq!(
        world
            .authors(INCIDENT_FEED, &incident, "VideoCallTranscriptRemoved")
            .await?,
        vec![Some(bob)]
    );

    // A call with nothing read in it takes nothing back, and says nothing.
    world
        .delete_as("IncidentVideoCall", &quiet.to_string(), bob)
        .await?;
    assert_eq!(
        world
            .entries(INCIDENT_FEED, &incident, "VideoCallTranscriptRemoved")
            .await?
            .len(),
        1
    );
    assert_eq!(world.sent("chat.delete").len(), 1);
    Ok(())
}

/// Editing a resolved incident, or resolving an incident in the same update as a field edit,
/// must not queue `RecordVideoCalls`; editing an open incident still queues it, and moving an
/// open incident's state alongside a field edit queues `RecordVideoCalls` once via the timeline
/// hook (#21284, Node #13291).
#[tokio::test]
async fn editing_a_resolved_incident_or_resolving_with_edit_does_not_queue_video_calls(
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
                "shouldStartVideoCall": true,
                "videoCallSource": "SlackHuddle",
            }),
        )
        .await?;
    let bob = world.person("bob", "U_BOB").await?;
    let acknowledged_state = world
        .states
        .iter()
        .find(|(name, _)| *name == "Acknowledged")
        .ok_or("missing Acknowledged state")?
        .1;
    let resolved_state = world
        .states
        .iter()
        .find(|(name, _)| *name == "Resolved")
        .ok_or("missing Resolved state")?
        .1;

    let clear_video_call_jobs = |pool: PgPool, incident: String| async move {
        sqlx::query(
            r#"DELETE FROM "ou_jobs"
               WHERE "queue" = 'RecordCreatedFollowUp'
                 AND "payload"->>'jobName' = 'RecordVideoCalls'
                 AND "payload"->'data'->>'recordId' ILIKE $1"#,
        )
        .bind(&incident)
        .execute(&pool)
        .await?;
        Ok::<(), sqlx::Error>(())
    };
    let count_video_call_jobs = |pool: PgPool, incident: String| async move {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "ou_jobs"
               WHERE "queue" = 'RecordCreatedFollowUp'
                 AND "payload"->>'jobName' = 'RecordVideoCalls'
                 AND "payload"->'data'->>'recordId' ILIKE $1"#,
        )
        .bind(&incident)
        .fetch_one(&pool)
        .await
    };

    // 1. Editing a resolved incident's title must not queue RecordVideoCalls.
    let resolved_incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "Outage to resolve",
                "incidentSeverityId": world.severity,
            }),
            json!({}),
        )
        .await?;
    world
        .create(
            "IncidentStateTimeline",
            json!({
                "projectId": world.project,
                "incidentId": resolved_incident,
                "incidentStateId": resolved_state,
            }),
            json!({}),
        )
        .await?;
    clear_video_call_jobs(world.pool.clone(), resolved_incident.clone()).await?;
    world
        .update_as(
            "Incident",
            &resolved_incident,
            json!({ "title": "Postmortem cleanup on resolved incident" }),
            bob,
        )
        .await?;
    assert_eq!(
        count_video_call_jobs(world.pool.clone(), resolved_incident).await?,
        0,
        "editing a resolved incident must not queue RecordVideoCalls"
    );

    // 2. Resolving an open incident in the same update as a title edit must not queue calls.
    let resolving_incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "Outage resolved with edit",
                "incidentSeverityId": world.severity,
            }),
            json!({}),
        )
        .await?;
    clear_video_call_jobs(world.pool.clone(), resolving_incident.clone()).await?;
    world
        .update_as(
            "Incident",
            &resolving_incident,
            json!({
                "title": "Resolved alongside title edit",
                "currentIncidentStateId": resolved_state,
            }),
            bob,
        )
        .await?;
    assert_eq!(
        count_video_call_jobs(world.pool.clone(), resolving_incident).await?,
        0,
        "resolving an incident in the same update as a rule-input edit must not queue RecordVideoCalls"
    );

    // 3. Editing an open incident without moving its state still queues RecordVideoCalls.
    let open_incident = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "Ongoing outage",
                "incidentSeverityId": world.severity,
            }),
            json!({}),
        )
        .await?;
    clear_video_call_jobs(world.pool.clone(), open_incident.clone()).await?;
    world
        .update_as(
            "Incident",
            &open_incident,
            json!({ "title": "Escalated ongoing outage" }),
            bob,
        )
        .await?;
    assert_eq!(
        count_video_call_jobs(world.pool.clone(), open_incident.clone()).await?,
        1,
        "editing an open incident should queue RecordVideoCalls"
    );

    // 4. Moving an open incident to Acknowledged alongside a title edit leaves video calls to
    // the state timeline hook rather than queuing a duplicate job from RecordChange.
    clear_video_call_jobs(world.pool.clone(), open_incident.clone()).await?;
    world
        .update_as(
            "Incident",
            &open_incident,
            json!({
                "title": "Acknowledged with edit",
                "currentIncidentStateId": acknowledged_state,
            }),
            bob,
        )
        .await?;
    assert_eq!(
        count_video_call_jobs(world.pool.clone(), open_incident).await?,
        1,
        "moving to an ongoing state with a field edit should queue RecordVideoCalls once"
    );

    Ok(())
}

/// #21677: a state change created with `CreateBy::defer_state_change_feed = true` (as monitor
/// evaluations do on resolve) never awaits Slack or Teams inside the create, even when Slack never
/// answers `chat.postMessage`, and propagates deferral when an alert auto-resolves its linked
/// incident.
#[test]
fn deferred_state_change_feed_resolves_without_waiting_on_hanging_slack() -> TestResult {
    on_a_deep_stack(deferred_state_change_feed_resolves_with_hanging_slack)
}

async fn deferred_state_change_feed_resolves_with_hanging_slack() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    world
        .rule("Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;
    world
        .rule_for("Alert", "Slack", json!({ "shouldCreateNewChannel": true }))
        .await?;

    // Enable auto-resolve of linked incidents when all linked alerts resolve.
    world
        .execute(format!(
            r#"UPDATE "Project" SET "resolveIncidentWhenAllLinkedAlertsResolved" = TRUE
               WHERE "_id" = '{}'"#,
            world.project
        ))
        .await?;
    let (alert_severity, _) = world.seed_other_kinds().await?;
    let alert_resolved = Uuid::new_v4();
    world
        .execute(format!(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isResolvedState")
               VALUES ('{alert_resolved}', 1, '{}', 'Resolved', '#22c55e', 2, TRUE)"#,
            world.project
        ))
        .await?;

    let incident_1 = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "Checkout down",
                "incidentSeverityId": world.severity,
            }),
            json!({}),
        )
        .await?;
    let incident_2 = world
        .create(
            "Incident",
            json!({
                "projectId": world.project,
                "title": "API latency",
                "incidentSeverityId": world.severity,
            }),
            json!({}),
        )
        .await?;
    let alert_1 = world
        .create(
            "Alert",
            json!({
                "projectId": world.project,
                "title": "High p99 latency",
                "alertSeverityId": alert_severity,
            }),
            json!({}),
        )
        .await?;
    world
        .execute(format!(
            r#"INSERT INTO "IncidentAlert" ("_id", "version", "projectId", "incidentId", "alertId")
               VALUES ('{}', 1, '{}', '{incident_2}', '{alert_1}')"#,
            Uuid::new_v4(),
            world.project
        ))
        .await?;

    // Finish initial RecordCreatedFollowUp jobs so Created cards are already announced and
    // subsequent state changes are not held behind Created.
    world.run_follow_up(&incident_1).await?;
    world.run_follow_up(&incident_2).await?;
    world.run_follow_up(&alert_1).await?;

    // Make Slack's chat.postMessage hang forever, and clear recorded calls.
    {
        let mut ws = world.workspaces.lock();
        ws.calls.clear();
        ws.hang_post_message = true;
    }

    // 1. Resolve incident_1 with typed `defer_state_change_feed = true`.
    let (_, resolved_state) = world.states[2];
    let inc_timeline_table =
        find_table("IncidentStateTimeline").ok_or("IncidentStateTimeline table")?;
    let mut create_inc = CreateBy::new(
        json!({
            "projectId": world.project,
            "incidentId": incident_1,
            "incidentStateId": resolved_state,
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        InteractionProps::root(),
    );
    create_inc.defer_state_change_feed = true;
    tokio::time::timeout(
        Duration::from_secs(5),
        world.service.create_with(inc_timeline_table, create_inc),
    )
    .await
    .map_err(|_| "resolving incident hung waiting on Slack chat.postMessage")??;

    // 2. Resolve alert_1 with typed `defer_state_change_feed = true` -> must auto-resolve
    //    linked incident_2 WITHOUT waiting on Slack either!
    let alert_timeline_table =
        find_table("AlertStateTimeline").ok_or("AlertStateTimeline table")?;
    let mut create_alert = CreateBy::new(
        json!({
            "projectId": world.project,
            "alertId": alert_1,
            "alertStateId": alert_resolved,
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        InteractionProps::root(),
    );
    create_alert.defer_state_change_feed = true;
    tokio::time::timeout(
        Duration::from_secs(5),
        world
            .service
            .create_with(alert_timeline_table, create_alert),
    )
    .await
    .map_err(|_| {
        "resolving alert (and linked incident) hung waiting on Slack chat.postMessage"
    })??;

    let post_calls_while_hanging = world
        .workspaces
        .lock()
        .calls
        .iter()
        .filter(|c| c.path == "/api/chat.postMessage")
        .count();
    assert_eq!(
        post_calls_while_hanging, 0,
        "deferred state changes must not call Slack chat.postMessage inline"
    );

    // Confirm RecordStateChangeFollowUp jobs were queued for incident_1, alert_1, AND incident_2!
    let queued_records: Vec<String> = sqlx::query_scalar(
        r#"SELECT LOWER("payload"->'data'->>'recordId') FROM "ou_jobs"
           WHERE "queue" = 'RecordCreatedFollowUp'
             AND "payload"->>'jobName' = 'RecordStateChangeFollowUp'"#,
    )
    .fetch_all(&world.pool)
    .await?;
    for expected in [&incident_1, &alert_1, &incident_2] {
        assert!(
            queued_records.contains(&expected.to_ascii_lowercase()),
            "expected RecordStateChangeFollowUp queued for {expected}, got {queued_records:?}"
        );
    }

    // Now unblock Slack and run incident_1's deferred job: the resolved message goes out.
    world.workspaces.lock().hang_post_message = false;
    let payload: Value = sqlx::query_scalar(
        r#"SELECT "payload" FROM "ou_jobs"
           WHERE "queue" = 'RecordCreatedFollowUp'
             AND "payload"->>'jobName' = 'RecordStateChangeFollowUp'
             AND "payload"->'data'->>'recordId' ILIKE $1
           LIMIT 1"#,
    )
    .bind(&incident_1)
    .fetch_one(&world.pool)
    .await?;
    world
        .run_job(
            "RecordStateChangeFollowUp",
            FollowUpHandlerKind::RecordStateChange,
            payload,
        )
        .await?;
    let post_calls_after = world.sent_soon("chat.postMessage", 1).await;
    assert!(
        !post_calls_after.is_empty(),
        "expected RecordStateChangeFollowUp worker to post resolved message to Slack"
    );

    Ok(())
}
