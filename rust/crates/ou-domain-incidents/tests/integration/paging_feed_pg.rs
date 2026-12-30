//! The feed of an on-call run's pages over Node's tables (`ou_domain_incidents::paging_feed`),
//! and a direct page's run, pages and notifications (`EscalationEngine::start_direct_page`) and
//! how the worker ends it (`endDirectPageIfItsPagesAreOver`):
//! what Node's `OnCallDutyPolicyExecutionLogTimelineService` and `UserOnCallLogTimelineService`
//! hooks told beyond their own rows - the incident's feed entries and each step's channel list -
//! with every input made the way production makes it: a run paged by the escalation engine
//! through the live dispatcher, its people's emails sent through the mail service, answered
//! through the page routes, a provider's report, and the stuck-notification job.

use crate::page_calls_pg::press;
use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Method, Request, StatusCode, Uri};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::{
    release_first_responder_holds_in_pg_with_feed, ObservabilityToolExecutor,
    PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, OnCallRunReader, PlaybookApproval, WorkspaceAccount,
    WorkspaceChannelNameSource, WorkspaceChannelsCreated, WorkspaceEventType,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspaceMessagingRelay, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
    WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate,
    PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::call_keypad::{
    sign_keypad_token, DomainKeypadAnswers, KEYPAD_TOKEN_PARAM,
};
use ou_domain_incidents::custom_channel_actions::{
    CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE, CUSTOM_CHANNEL_INVALID_LINK_MESSAGE,
    CUSTOM_CHANNEL_NOT_A_CHANNEL_PAGE_MESSAGE,
};
use ou_domain_incidents::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageNotPaged, DirectPageNotPagedReason,
    DirectPageRequest, DirectPageRun, DirectPageTargets, DirectPageWorkflow, EscalationEngine,
    StartExecutionRequest, TriggeredRecordKind,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::execute_pending::{
    execute_pending_runs, ExecutePendingDeps, PendingRunsExecuted,
};
use ou_domain_incidents::policy_runs::in_flight::{read_started_feed_pending, StartedFeedKind};
use ou_domain_incidents::policy_runs::page_again::{page_again_after_ack_timeout, PageAgainDeps};
use ou_domain_incidents::policy_runs::run_message::{
    refresh_on_call_policy_run_message_now, RunMessageConfig,
};
use ou_domain_incidents::policy_runs::undelivered_level::{
    UndeliveredLevels, UndeliveredLevelsRelay,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, run_stuck_notification_check, UserOnCallPendingDeps,
    UserOnCallPendingReport,
};
use ou_domain_incidents::schedule_math::{
    LayerConfig, OverrideContext, RestrictionTimes, RotationInterval, RotationUnit,
    ScheduleResolution, UserOverrideRecord,
};
use ou_domain_incidents::state::{
    DomainError, EscalationRuleRecord, IncidentsDomainState, IncidentsSharedParts, ManualClock,
    NotificationDispatcher, OnCallPolicyRecord, OnCallScheduleRecord, OnCallStore,
    StoredScheduleLayer, StoredScheduleLayerUser, StoredUserOverride, UnconfiguredAiDraftProvider,
    UnconfiguredTranscriptProvider,
};
use ou_model_hooks::DashboardUrl;
use ou_monitor::record_text::MonitorIdentity;
use ou_monitor::records::{
    DependencySuppression, MonitorRecordResources, MonitorRecords, Opening, RecordKind,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::{PgEmailStore, STUCK_NOTIFICATION_STATUS_MESSAGE};
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::{
    record_provider_report, PROVIDER_REPORT_MOVES_ON_FROM,
};
use ou_notifications::on_call_answers::OnCallKeypadAnswersRelay;
use ou_notifications::provider_webhooks::{InMemoryTwilioAccounts, Webhook, PUBLIC_BASE};
use ou_notifications::router::{
    notification_router, NotificationDataStore, NotificationRouterState, PgNotificationDataStore,
};
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::slack::SlackClient;
use ou_notifications::twilio_requests::{TwilioCallbackChecks, TwilioSigner};
use ou_notifications::voice_sms::TwimlStep;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use ou_testkit::TestPgDatabase;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::net::TcpListener;
use tokio::sync::RwLock;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ: &str = "11111111-1111-4111-8111-111111111111";
const ADA: &str = "22222222-2222-4222-8222-222222222222";
const GRACE: &str = "33333333-3333-4333-8333-333333333333";
const INC_1: &str = "55555555-5555-4555-8555-555555555551";
const INC_STATE: &str = "77777777-7777-4777-8777-777777777771";
const INC_ACKNOWLEDGED: &str = "77777777-7777-4777-8777-777777777772";
const INC_SEV: &str = "88888888-8888-4888-8888-888888888881";
const TEAM: &str = "99999999-9999-4999-8999-999999999991";
const POLICY: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaa1";
const RULE_1: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb1";
const RULE_2: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbb2";
const HOST: &str = "oneuptime.example.com";

/// The incident's feed as the Dashboard links its people and its policy.
fn policy_link() -> String {
    format!("[Payments](https://{HOST}/dashboard/{PROJ}/on-call-duty/policies/{POLICY})")
}

fn person(name: &str, user: &str) -> String {
    format!("[{name}](https://{HOST}/dashboard/{PROJ}/users/{user})")
}

#[derive(Debug, Clone)]
struct RecordingMailTransport {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail_with: Arc<Mutex<Option<String>>>,
    answers: Arc<RwLock<()>>,
}

#[async_trait]
impl MailTransport for RecordingMailTransport {
    fn provider_name(&self) -> &'static str {
        "MockSendGrid"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let _answers = self.answers.read().await;
        if let Some(refusal) = self.fail_with.lock().clone() {
            return Err(EmailError::Smtp {
                response_code: Some(550),
                response: refusal.clone(),
                message: refusal,
                refused_inline_images: false,
            });
        }
        self.sent.lock().push(message.clone());
        Ok(Some("mock-msg-id".to_string()))
    }
}

/// A mail service that keeps what it sends, or refuses it as `fail_with` says.
#[derive(Debug, Clone, Default)]
struct MockMailTransports {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail_with: Arc<Mutex<Option<String>>>,
    /// Held for writing, it answers nobody.
    answers: Arc<RwLock<()>>,
}

impl MockMailTransports {
    fn transport(&self) -> RecordingMailTransport {
        RecordingMailTransport {
            sent: Arc::clone(&self.sent),
            fail_with: Arc::clone(&self.fail_with),
            answers: Arc::clone(&self.answers),
        }
    }
}

#[async_trait]
impl MailTransports for MockMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(MockMailTransports::transport(self)))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(MockMailTransports::transport(self))
    }
}

/// A server over a database of its own: the records' service with this crate's hooks, the
/// on-call store and the live dispatcher telling the feed of the pages they write, the
/// escalation engine over them, the on-call routes, and Ada's session.
struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    cache: Arc<LocalCacheBackend>,
    feed: PagingFeed,
    transports: MockMailTransports,
    engine: EscalationEngine,
    store: Arc<dyn OnCallStore>,
    /// The live dispatcher, which the person-page job sends through.
    live: Arc<LiveNotificationDispatcher>,
    /// The project's chats: none until a test connects one.
    workspaces: WorkspaceMessagingRelay,
    dispatcher: Arc<dyn NotificationDispatcher>,
    undelivered_levels: UndeliveredLevelsRelay,
    state: Arc<IncidentsDomainState>,
    app: Router,
    ada: String,
    /// The workflows the server would start on what it writes itself.
    told: ToldWorkflows,
}

async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada-1', 1, 'System', now(), now()),
                  ('{GRACE}', 'Grace Hopper', 'grace@example.com', 'grace-2', 1, 'System', now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Acme Corp', 'acme-corp-1', 1, 'System', now(), now());
           INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_STATE}', '{PROJ}', 'Investigating', 'investigating-1', '#dc2626', 1, true, false, false, 1, 'System', now(), now()),
                  ('{INC_ACKNOWLEDGED}', '{PROJ}', 'Acknowledged', 'acknowledged-1', '#f59e0b', 2, false, true, false, 1, 'System', now(), now());
           INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_SEV}', '{PROJ}', 'Critical', 'critical-1', '#dc2626', 1, 1, 'System', now(), now());
           INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{TEAM}', '{PROJ}', 'SRE', 'sre-1', 1, 'System', now(), now());
           INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{TEAM}', '{PROJ}', '{ADA}', true, now(), 1, 'System', now(), now()),
                  (gen_random_uuid(), '{TEAM}', '{PROJ}', '{GRACE}', true, now(), 1, 'System', now(), now());
           INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{INC_1}', '{PROJ}', 'API Outage', 'Elevated 500s', 'api-outage-1', '{INC_STATE}', '{INC_SEV}', 1, 'INC-1', 1, 'System', now(), now());"#
    )))
    .execute(pool)
    .await?;
    // Each of them is paged by email at once, by a rule of their own.
    for user in [ADA, GRACE] {
        let email_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email", "verificationCode",
                   "isVerified", "version", "createdAt", "updatedAt")
               VALUES ($1, $2::uuid, $3::uuid, $4, '123456', true, 1, now(), now())"#,
        )
        .bind(email_id)
        .bind(PROJ)
        .bind(user)
        .bind(format!("{user}@oncall.example.com"))
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut", "version",
                   "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), $1::uuid, $2::uuid,
                   'When incident on-call policy is executed', $3::uuid, $4, 0, false, 1, now(), now())"#,
        )
        .bind(PROJ)
        .bind(user)
        .bind(INC_SEV)
        .bind(email_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn mail_service(service: &Arc<PgService>) -> (Arc<MailService>, MockMailTransports) {
    let transports = MockMailTransports::default();
    let env = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test-key".to_string()),
            sendgrid_from_email: Some("noreply@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime Test".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let mail = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(service))),
        Arc::new(transports.clone()),
        env,
        EmailRenderSettings::default(),
        "https://admin.oneuptime.test".to_string(),
    ));
    (mail, transports)
}

async fn world() -> Result<Option<World>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    let told = ToldWorkflows::install(&pool);
    let dashboard = DashboardUrl::new(true, HOST);
    let cache = Arc::new(LocalCacheBackend::new(500));
    let mut hooks = PgHookRegistry::new();
    let undelivered_levels = UndeliveredLevelsRelay::default();
    let workspaces = WorkspaceMessagingRelay::default();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(dashboard.clone())
            .with_undelivered_levels(undelivered_levels.clone())
            .with_workspace_messaging(workspaces.clone())
            .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let feed = PagingFeed::new(pool.clone(), Arc::clone(&service), dashboard)
        .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>)
        .with_workspace_messaging(Arc::new(workspaces.clone()) as Arc<dyn WorkspaceMessaging>);
    let (mail, transports) = mail_service(&service);
    let live = Arc::new(
        LiveNotificationDispatcher::new(pool.clone(), Some(mail), "test-secret", None)
            .with_paging_feed(feed.clone()),
    );
    let dispatcher: Arc<dyn NotificationDispatcher> = live.clone();
    let store: Arc<dyn OnCallStore> = Arc::new(
        PgOnCallStore::new(pool.clone(), "test-secret", None).with_paging_feed(feed.clone()),
    );
    store
        .upsert_policy(OnCallPolicyRecord {
            id: POLICY.to_string(),
            project_id: PROJ.to_string(),
            name: "Payments".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    for (id, order, name, user) in [(RULE_1, 1, "Level 1", ADA), (RULE_2, 2, "DBA leads", GRACE)] {
        store
            .upsert_escalation_rule(EscalationRuleRecord {
                id: id.to_string(),
                project_id: PROJ.to_string(),
                on_call_duty_policy_id: POLICY.to_string(),
                name: name.to_string(),
                order,
                escalate_after_in_minutes: 30,
                user_ids: vec![user.to_string()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
                next_in_rotation_schedule_ids: Vec::new(),
            })
            .await?;
    }
    let clock = Arc::new(ManualClock::new(Utc::now()));
    let engine = EscalationEngine::new(Arc::clone(&store), Arc::clone(&dispatcher), clock.clone());

    let auth = Arc::new(InMemoryAuthResolver::new("paging-feed-test"));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        ADA,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        ADA,
        PROJ,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectMember")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let ada = auth.sign_user_jwt(&UserSessionClaims {
        user_id: ADA.to_string(),
        session_id: Some(format!("session-{ADA}")),
        is_master_admin: false,
        exp: None,
    })?;
    let state = IncidentsDomainState::new(
        auth,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::clone(&store),
        Arc::new(UnconfiguredAiDraftProvider),
        Arc::new(UnconfiguredTranscriptProvider),
        Arc::clone(&dispatcher),
        "test-secret",
        clock,
        IncidentsSharedParts::in_process(),
    );
    Ok(Some(World {
        _db: db,
        pool,
        service,
        cache,
        feed,
        transports,
        engine,
        store,
        live,
        workspaces,
        dispatcher,
        undelivered_levels,
        state: Arc::clone(&state),
        app: ou_domain_incidents::build_router(state),
        ada,
        told,
    }))
}

/// What a new incident asks of the policy.
fn page_about_the_incident() -> StartExecutionRequest {
    StartExecutionRequest {
        project_id: PROJ.to_string(),
        on_call_duty_policy_id: POLICY.to_string(),
        record_kind: TriggeredRecordKind::Incident,
        record_id: INC_1.to_string(),
        trigger_title: "API Outage".to_string(),
        is_test_page: false,
    }
}

impl World {
    /// Starts the policy for the incident, as a new incident starts it.
    /// A rule of `user`'s that emails them again `minutes` after they are paged.
    async fn email_again_after(&self, user: &str, minutes: i32) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType",
                   "incidentSeverityId", "userEmailId", "notifyAfterMinutes", "isOptOut", "version",
                   "createdAt", "updatedAt")
               SELECT gen_random_uuid(), r."projectId", r."userId", r."ruleType",
                   r."incidentSeverityId", r."userEmailId", $2, false, 1, now(), now()
               FROM "UserNotificationRule" r WHERE r."userId" = $1::uuid LIMIT 1"#,
        )
        .bind(user)
        .bind(minutes)
        .execute(&self.pool)
        .await
        .map(drop)
    }

    /// Starts the policy for the incident, and waits for its emails to go out.
    async fn start(&self) -> Result<String, Box<dyn std::error::Error>> {
        let run = self.page().await?;
        on_their_way::finish().await;
        Ok(run)
    }

    /// Starts the policy for the incident: its emails are on their way.
    async fn page(&self) -> Result<String, Box<dyn std::error::Error>> {
        let (run, _) = self
            .engine
            .start_execution(page_about_the_incident())
            .await?;
        Ok(run.id)
    }

    /// Ada's request to a page route.
    async fn post_as_ada(
        &self,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("authorization", format!("Bearer {}", self.ada))
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let response = self.app.clone().oneshot(request).await?;
        on_their_way::finish().await;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, value))
    }

    /// The incident's on-call feed entries, oldest first: what each says, and its colour.
    async fn feed(&self) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "IncidentFeed"
               WHERE "incidentId" = $1::uuid AND "incidentFeedEventType" = 'OnCallPolicy'
               ORDER BY "postedAt" ASC, "createdAt" ASC, "_id" ASC"#,
        )
        .bind(INC_1)
        .fetch_all(&self.pool)
        .await
    }

    /// The channels the run's line for `user` keeps, as the Execution Timeline reads them.
    async fn channels_of_line(
        &self,
        run_id: &str,
        user: &str,
    ) -> Result<Option<Value>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "notificationChannels" FROM "OnCallDutyPolicyExecutionLogTimeline"
               WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "alertSentToUserId" = $2::uuid
               ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .bind(run_id)
        .bind(user)
        .fetch_one(&self.pool)
        .await
    }

    /// The notification the run sent `user`, and the line it is of.
    async fn notification_of(&self, run_id: &str, user: &str) -> Result<(Uuid, Uuid), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "_id", "onCallDutyPolicyExecutionLogTimelineId" FROM "UserOnCallLogTimeline"
               WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "userId" = $2::uuid
               ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .bind(run_id)
        .bind(user)
        .fetch_one(&self.pool)
        .await
    }
}

impl World {
    /// Has the hooks look a level again as the server does, once one of its notifications is
    /// reported undelivered.
    fn looks_levels_again(&self) {
        self.undelivered_levels
            .fill(Arc::new(UndeliveredLevels::new(
                self.pool.clone(),
                Arc::new(LocalCacheBackend::new(100)),
                Arc::clone(&self.store),
                Arc::clone(&self.dispatcher),
                RunMessageConfig::default(),
            )));
    }

    /// The lines of the run's timeline, oldest first: whom each paged, its status and message.
    async fn lines(
        &self,
        run_id: &str,
    ) -> Result<Vec<(Option<Uuid>, String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "alertSentToUserId", "status", "statusMessage"
               FROM "OnCallDutyPolicyExecutionLogTimeline"
               WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Waits for the run to have paged level `rule`, as a move in the background does.
    async fn is_on(&self, run_id: &str, rule: &str) -> Result<bool, sqlx::Error> {
        for _ in 0..200 {
            let on: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "lastExecutedEscalationRuleId" FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "_id" = $1::uuid AND "statusMessage" = 'First escalation rule executed...'"#,
            )
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await?
            .flatten();
            if on.is_some_and(|on| on.to_string() == rule) {
                return Ok(true);
            }
            tokio::time::sleep(StdDuration::from_millis(50)).await;
        }
        Ok(false)
    }
}

const GREEN: &str = "#22c55e";
const RED: &str = "#ef4444";
const YELLOW: &str = "#ffbf53";

/// What the incident's feed says of a run that Ada's answer ended (`getRunStatusMarkdown`).
const ADA_ACKNOWLEDGED: &str = "Incident acknowledged by Ada Lovelace (ada@example.com).";

/// What the incident's feed says when Ada escalates her page from a message by `channel`.
fn ada_escalated(channel: &str) -> (String, String) {
    let ada = person("Ada Lovelace", ADA);
    let policy = policy_link();
    (
        format!(
            "**{ada}** escalated the page from on-call policy **{policy}** at **Level 1 of 2** via {channel}."
        ),
        YELLOW.to_string(),
    )
}

#[tokio::test]
async fn a_page_tells_the_incident_whom_it_is_paging_by_what_and_who_answered() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // Ada's rules email her again after ten minutes, so her page stays open until she answers.
    w.email_again_after(ADA, 10).await?;
    let run = w.start().await?;
    assert_eq!(w.transports.sent.lock().len(), 1);

    // The run's line for Ada, as her email went out.
    assert_eq!(
        w.feed().await?,
        vec![(
            format!(
                "On-call policy **{}** is paging **{}** via email at **Level 1 of 2**.",
                policy_link(),
                person("Ada Lovelace", ADA)
            ),
            GREEN.to_string()
        )]
    );
    assert_eq!(w.channels_of_line(&run, ADA).await?, Some(json!(["Email"])));

    // Ada acknowledges the page through the page route: first the acknowledgement entry in her
    // name, then the run stopping, which says who acknowledged (#15932).
    let (status, body) = w
        .post_as_ada(
            &format!("/on-call-page/acknowledge/incident/{INC_1}"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "acknowledged": 1 }));
    let feed = w.feed().await?;
    assert_eq!(feed.len(), 3, "{feed:?}");
    assert_eq!(
        feed[1],
        (
            format!(
                "**{}** acknowledged the page from on-call policy **{}** at **Level 1 of 2**.",
                person("Ada Lovelace", ADA),
                policy_link()
            ),
            GREEN.to_string()
        )
    );
    assert_eq!(
        feed[2],
        (
            format!(
                "On-call policy **{}** stopped paging.\n\n{ADA_ACKNOWLEDGED}",
                policy_link()
            ),
            GREEN.to_string()
        )
    );
    // The workflows that wait for the run hear that it ended, once.
    let told = w.told.updated("OnCallDutyPolicyExecutionLog");
    let ended: Vec<&str> = (told.iter())
        .filter(|(_, columns)| columns["status"] == "Execution Completed")
        .map(|(ended, _)| ended.as_str())
        .collect();
    assert_eq!(ended, [run.as_str()]);
    // Her acknowledged email still names the channel the page went out by.
    assert_eq!(w.channels_of_line(&run, ADA).await?, Some(json!(["Email"])));
    Ok(())
}

#[tokio::test]
async fn an_email_that_could_not_go_out_and_an_escalation_are_told_once_each() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    *w.transports.fail_with.lock() = Some("550 mailbox unavailable".to_string());
    let mail_service = Arc::clone(&w.transports.answers).write_owned().await;
    let run = w.page().await?;
    drop(mail_service);
    on_their_way::finish().await;
    *w.transports.fail_with.lock() = None;

    // The mail service refused the email once it was on its way: the entry says that it could
    // not go out, never why, and the line then names no channel the page went out by.
    let feed = w.feed().await?;
    assert_eq!(
        feed,
        vec![
            (
                format!(
                    "On-call policy **{}** is paging **{}** via email at **Level 1 of 2**.",
                    policy_link(),
                    person("Ada Lovelace", ADA)
                ),
                GREEN.to_string()
            ),
            (
                format!(
                    "On-call policy **{}** could not page **{}** via email at **Level 1 of 2**.",
                    policy_link(),
                    person("Ada Lovelace", ADA)
                ),
                RED.to_string()
            ),
        ]
    );
    assert!(!feed.iter().any(|(text, _)| text.contains("550")));
    assert_eq!(w.channels_of_line(&run, ADA).await?, Some(json!([])));

    // A second report of the same failure is no news.
    let (notification, _) = w.notification_of(&run, ADA).await?;
    assert!(
        !record_provider_report(
            &w.service,
            notification,
            "Error",
            "Bounced",
            &PROVIDER_REPORT_MOVES_ON_FROM
        )
        .await?
    );
    assert_eq!(w.feed().await?.len(), 2);

    // Ada escalates through the page route: her entry, then Grace paged at the next level.
    let (status, body) = w
        .post_as_ada(
            &format!("/on-call-page/pass-on/incident/{INC_1}"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let feed = w.feed().await?;
    assert_eq!(feed.len(), 4, "{feed:?}");
    assert_eq!(
        feed[2],
        (
            format!(
                "**{}** escalated the page from on-call policy **{}** at **Level 1 of 2**.",
                person("Ada Lovelace", ADA),
                policy_link()
            ),
            YELLOW.to_string()
        )
    );
    assert_eq!(
        feed[3],
        (
            format!(
                "On-call policy **{}** is paging **{}** via email at **DBA leads** (Level 2 of 2).",
                policy_link(),
                person("Grace Hopper", GRACE)
            ),
            GREEN.to_string()
        )
    );
    assert_eq!(
        w.channels_of_line(&run, GRACE).await?,
        Some(json!(["Email"]))
    );
    Ok(())
}

#[tokio::test]
async fn a_call_not_answered_is_told_as_the_provider_reports_it() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let run = w.start().await?;
    // A call to Ada went out later at her level, as her rules send one.
    let (_, line) = w.notification_of(&run, ADA).await?;
    let call = insert_notification(&w.pool, &run, line, ADA, CALL, "Sent", Utc::now()).await?;
    assert!(
        record_provider_report(
            &w.service,
            call,
            "Not Answered",
            "Call ID: CA1. The call was not answered: it went to voicemail, and a message was left.",
            &PROVIDER_REPORT_MOVES_ON_FROM,
        )
        .await?
    );
    let feed = w.feed().await?;
    assert_eq!(
        feed.last(),
        Some(&(
            format!(
                "**{}** did not answer the phone call from on-call policy **{}** at **Level 1 of 2**. It went to voicemail, and a message was left.",
                person("Ada Lovelace", ADA),
                policy_link()
            ),
            YELLOW.to_string()
        ))
    );
    // The call rang her phone: it went out, and the line names it.
    assert_eq!(
        w.channels_of_line(&run, ADA).await?,
        Some(json!(["Call", "Email"]))
    );
    Ok(())
}

/// A notification of the run's line `line` to `user`, by a new number of theirs in the method
/// table `method_table` (its column `method`), written as the dispatcher writes one, at `at`.
async fn insert_notification(
    pool: &PgPool,
    run: &str,
    line: Uuid,
    user: &str,
    (method_table, method): (&str, &str),
    status: &str,
    at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let method_id = Uuid::new_v4();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{method_table}" ("_id", "projectId", "userId", "phone", "verificationCode",
               "isVerified", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2::uuid, $3::uuid, '+14155550100', '123456', false, 1, 'System', now(), now())"#
    )))
    .bind(method_id)
    .bind(PROJ)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "userNotificationLogId",
               "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", "userNotificationEventType",
               "triggeredByIncidentId", "status", "statusMessage", "{method}", "version",
               "createdByActorType", "createdAt", "updatedAt")
           SELECT $1, u."projectId", u."userId", u."_id", u."onCallDutyPolicyId",
               u."onCallDutyPolicyExecutionLogId", $3, u."userNotificationEventType",
               u."triggeredByIncidentId", $4, 'Sending.', $7, 1, 'System', $5, $5
           FROM "UserOnCallLog" u
           WHERE u."onCallDutyPolicyExecutionLogId" = $2::uuid AND u."userId" = $6::uuid
           LIMIT 1"#
    )))
    .bind(id)
    .bind(run)
    .bind(line)
    .bind(status)
    .bind(at)
    .bind(user)
    .bind(method_id)
    .execute(pool)
    .await?;
    Ok(id)
}

const CALL: (&str, &str) = ("UserCall", "userCallId");
const SMS: (&str, &str) = ("UserSMS", "userSmsId");
const WHATSAPP: (&str, &str) = ("UserWhatsApp", "userWhatsAppId");

/// What a notification says of itself: its status, whether it is acknowledged, and when.
async fn answered(
    pool: &PgPool,
    notification: Uuid,
) -> Result<(Option<String>, Option<bool>, bool), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "status", "isAcknowledged", "acknowledgedAt" IS NOT NULL
           FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
    )
    .bind(notification)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn the_stuck_check_tells_the_feed_of_what_it_settles_within_a_day_only() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let run = w.start().await?;
    let (_, line) = w.notification_of(&run, ADA).await?;
    let now = Utc::now();
    // An SMS still Sending when the day in which it is sent again is over.
    let stuck = insert_notification(
        &w.pool,
        &run,
        line,
        ADA,
        SMS,
        "Sending",
        now - Duration::minutes(25 * 60 + 30),
    )
    .await?;
    // One still Sending from two days ago, which a check that did not run left behind.
    let old = insert_notification(
        &w.pool,
        &run,
        line,
        ADA,
        WHATSAPP,
        "Sending",
        now - Duration::hours(48),
    )
    .await?;
    // One written two hours ago, which is sent again.
    let fresh = insert_notification(
        &w.pool,
        &run,
        line,
        ADA,
        SMS,
        "Sending",
        now - Duration::hours(2),
    )
    .await?;
    let before = w.feed().await?.len();

    let checked = run_stuck_notification_check(&w.service, &w.pool, now).await?;
    assert_eq!(checked.within_the_look_back.found, 1);
    assert_eq!(checked.within_the_look_back.settled, 1);
    assert_eq!(checked.before_the_look_back.settled, 1);

    for (id, status) in [(stuck, "Error"), (old, "Error"), (fresh, "Sending")] {
        let (written, message): (String, String) = sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(written, status);
        if status == "Error" {
            assert_eq!(message, STUCK_NOTIFICATION_STATUS_MESSAGE);
        }
    }
    // The one of the last day is told of; the one from two days ago is long over, and is not.
    let feed = w.feed().await?;
    assert_eq!(feed.len(), before + 1, "{feed:?}");
    assert_eq!(
        feed.last(),
        Some(&(
            format!(
                "On-call policy **{}** could not page **{}** via SMS at **Level 1 of 2**.",
                policy_link(),
                person("Ada Lovelace", ADA)
            ),
            RED.to_string()
        ))
    );

    // A second run settles nothing.
    let again = run_stuck_notification_check(&w.service, &w.pool, now).await?;
    assert_eq!(again.settled(), 0);
    assert_eq!(w.feed().await?.len(), before + 1);
    Ok(())
}

#[tokio::test]
async fn a_step_written_through_the_records_service_is_told_once_when_its_status_changes(
) -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let run = w.start().await?;
    let before = w.feed().await?.len();
    // Ada's page ends in error, written through the records' service as the pager writes it:
    // its hooks mark the run's line for her, whose own hooks tell the incident's feed.
    let page: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "UserOnCallLog"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "userId" = $2::uuid"#,
    )
    .bind(&run)
    .bind(ADA)
    .fetch_one(&w.pool)
    .await?;
    let pages = ou_db_pg::find_table("UserOnCallLog").ok_or("no UserOnCallLog table")?;
    let mut data = serde_json::Map::new();
    data.insert("status".to_string(), json!("Error"));
    data.insert(
        "statusMessage".to_string(),
        json!("None of the notifications could go out"),
    );
    for _ in 0..2 {
        w.service
            .update_one_by_id(
                pages,
                page,
                data.clone(),
                None,
                &ou_db_pg::InteractionProps::root(),
            )
            .await?;
    }
    let feed = w.feed().await?;
    assert_eq!(feed.len(), before + 1, "{feed:?}");
    assert_eq!(
        feed.last(),
        Some(&(
            format!(
                "On-call policy **{}** could not page **{}** at **Level 1 of 2**.\n\nNone of the notifications could go out.",
                policy_link(),
                person("Ada Lovelace", ADA)
            ),
            RED.to_string()
        ))
    );
    Ok(())
}

/// Ada's email is reported bounced while her level waits half an hour for her: nobody at it can
/// be reached, so Grace, at the next level, is paged now and not then, and the level says why.
/// Her level is the last: the same report of her email leaves the run to its wait.
#[tokio::test]
async fn a_level_none_of_whose_pages_was_delivered_moves_on_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.looks_levels_again();
    let run = w.start().await?;
    assert!(w.is_on(&run, RULE_1).await?);
    let bounced = |notification: Uuid| {
        record_provider_report(
            &w.service,
            notification,
            "Error",
            "Delivery status: Bounced.",
            &PROVIDER_REPORT_MOVES_ON_FROM,
        )
    };
    let (ada_email, _) = w.notification_of(&run, ADA).await?;
    assert!(bounced(ada_email).await?);

    assert!(w.is_on(&run, RULE_2).await?, "{:?}", w.lines(&run).await?);
    let lines = w.lines(&run).await?;
    assert!(
        lines.contains(&(
            None,
            "Skipped".to_string(),
            "No page at this level was delivered, so the policy moved on at once.".to_string()
        )),
        "{lines:?}"
    );
    let (grace_email, _) = w.notification_of(&run, GRACE).await?;

    // The last level of the pass waits out its wait, whatever is reported of its pages.
    assert!(bounced(grace_email).await?);
    tokio::time::sleep(StdDuration::from_millis(500)).await;
    let (status, wait): (String, i32) = sqlx::query_as(
        r#"SELECT "status", "executeNextEscalationRuleInMinutes" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1::uuid"#,
    )
    .bind(&run)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!((status.as_str(), wait), ("Executing", 30));
    assert_eq!(w.lines(&run).await?.len(), lines.len());
    Ok(())
}

/// The only page of Ada's level is a WhatsApp message, which Meta takes and then reports that it
/// could not deliver: Grace, at the next level, is paged now. Once three in a row went that way,
/// On-Call Readiness names Ada's number, and why.
#[tokio::test]
async fn a_level_whose_only_page_whatsapp_did_not_deliver_moves_on_at_once() -> TestResult {
    use ou_domain_incidents::readiness;
    use ou_notifications::messaging_push::WhatsAppClient;
    use ou_notifications::provider_webhooks::{Webhook, PUBLIC_BASE};
    use ou_notifications::router::{notification_router, NotificationRouterState};
    use ou_notifications::PgWhatsAppStatusStore;
    use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let w = ou_testkit::or_skip!(world().await?);
    w.looks_levels_again();
    let run = w.start().await?;
    let (mut page, _) = w.notification_of(&run, ADA).await?;
    let (phone, server) = (Uuid::new_v4(), Uuid::nil());
    // Ada has a WhatsApp number and no email, and is to be sent a message now.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserWhatsApp" ("_id", "projectId", "userId", "phone", "verificationCode",
               "isVerified", "version")
           VALUES ('{phone}', '{PROJ}', '{ADA}', '+14155550100', '123456', true, 1);
           INSERT INTO "GlobalConfig" ("_id", "version") VALUES ('{server}', 1)
           ON CONFLICT ("_id") DO NOTHING;
           UPDATE "GlobalConfig" SET "metaWhatsAppAccessToken" = 'token',
               "metaWhatsAppPhoneNumberId" = '1';
           UPDATE "Project" SET "enableWhatsAppNotifications" = true;
           UPDATE "UserOnCallLogTimeline" SET "userEmailId" = NULL, "userWhatsAppId" = '{phone}',
               "status" = 'Sending', "statusMessage" = 'Sending'
           WHERE "_id" = '{page}';"#
    )))
    .execute(&w.pool)
    .await?;
    let taken = Arc::new(AtomicUsize::new(1));
    let meta = Router::new().fallback(move || {
        let id = format!("wamid.{}", taken.fetch_add(1, Ordering::SeqCst));
        async move { axum::Json(json!({ "messages": [{ "id": id }] })) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, meta).await });
    let (pool, env) = (w.pool.clone(), EnvSource::new());
    let sender = ChannelDispatcher::new(pool, None, &env, false, PUBLIC_BASE)
        .with_whatsapp_client(WhatsAppClient::new(address));
    let routes = NotificationRouterState {
        whatsapp_app_secret: Some("secret-1".to_owned()),
        whatsapp_statuses: Arc::new(PgWhatsAppStatusStore::new(w.pool.clone())),
        ..NotificationRouterState::default()
    };
    let routes = routes.with_pg_stores(w.pool.clone(), Arc::clone(&w.service), None);
    let routes = notification_router(Arc::new(routes));

    for message in 1..=3 {
        if message > 1 {
            // Ada's next page.
            page = sqlx::query_scalar(
                r#"INSERT INTO "UserOnCallLogTimeline" ("projectId", "userId",
                       "userNotificationLogId", "onCallDutyPolicyId",
                       "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                       "userNotificationEventType", "triggeredByIncidentId", "userWhatsAppId",
                       "status", "statusMessage", "version")
                   SELECT "projectId", "userId", "userNotificationLogId", "onCallDutyPolicyId",
                       "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                       "userNotificationEventType", "triggeredByIncidentId", "userWhatsAppId",
                       'Sending', 'Sending', 1
                   FROM "UserOnCallLogTimeline" WHERE "_id" = $1
                   RETURNING "_id""#,
            )
            .bind(page)
            .fetch_one(&w.pool)
            .await?;
        }
        let about = NotificationAbout {
            project_id: Some(Uuid::parse_str(PROJ)?),
            user_on_call_log_timeline_id: Some(page),
            ..NotificationAbout::default()
        };
        let (to, says) = ("+14155550100", "API Outage");
        let sent = sender
            .send_whatsapp(to, "outage", "en", says, &[], &HashMap::new(), says, &about)
            .await;
        assert!(sent.sent, "{}", sent.status_message);

        let failed = json!({
            "id": format!("wamid.{message}"), "status": "failed",
            "timestamp": Utc::now().timestamp().to_string(),
            "errors": [{ "code": 131_026, "title": "Message undeliverable" }],
        });
        let event = json!({
            "object": "whatsapp_business_account",
            "entry": [{ "changes": [{ "value": { "statuses": [failed] } }] }],
        });
        let report = Webhook::with_json("WhatsApp", "secret-1", "/whatsapp/webhook", &event)?;
        let answer = routes.clone().oneshot(report.request()?).await?;
        assert_eq!(answer.status(), StatusCode::OK);
        let lines = w.lines(&run).await?;
        assert!(w.is_on(&run, RULE_2).await?, "{message}: {lines:?}");
    }

    let store = PgOnCallStore::new(w.pool.clone(), String::new(), None);
    let readiness = readiness::summary(&store, PROJ, Some(POLICY), Utc::now()).await?;
    let mut people = readiness.people.iter();
    let ada = people.find(|person| person.user_name == "Ada Lovelace");
    let reasons = &ada.ok_or("Ada is on the policy")?.reasons;
    let why = " were not delivered (Meta error 131026: Meta could not deliver the message to this number, for example because it does not use WhatsApp)";
    assert!(
        reasons.iter().any(|reason| {
            reason.starts_with("The last 3 WhatsApp messages to +1") && reason.ends_with(why)
        }),
        "{reasons:?}"
    );
    Ok(())
}

/// The only page of Ada's level is a call, which Twilio takes and then reports that it could not
/// connect: Grace, at the next level, is paged now.
#[tokio::test]
async fn a_level_whose_only_page_was_a_failed_call_moves_on_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.looks_levels_again();
    let run = w.start().await?;
    let (page, _) = w.notification_of(&run, ADA).await?;
    let phone = Uuid::new_v4();
    // Ada has a phone and no email, and is to be called now.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "UserCall" ("_id", "projectId", "userId", "phone", "verificationCode",
               "isVerified", "version")
           VALUES ('{phone}', '{PROJ}', '{ADA}', '+14155550100', '123456', true, 1);
           UPDATE "Project" SET "enableCallNotifications" = true;
           UPDATE "UserOnCallLogTimeline" SET "userEmailId" = NULL, "userCallId" = '{phone}',
               "status" = 'Sending', "statusMessage" = 'Sending'
           WHERE "_id" = '{page}';"#
    )))
    .execute(&w.pool)
    .await?;
    let account = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "secret-1",
        "twilioPrimaryPhoneNumber": "+15550001111",
    });
    save_server_telephony(&w.pool, &account).await?;
    let asked: Arc<Mutex<String>> = Arc::default();
    let kept = Arc::clone(&asked);
    let twilio = Router::new().fallback(move |body: String| {
        *kept.lock() = body;
        async { axum::Json(json!({ "sid": "CA1" })) }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, twilio).await });

    let (pool, env) = (w.pool.clone(), EnvSource::new());
    let sender =
        ChannelDispatcher::new(pool, None, &env, false, PUBLIC_BASE).with_twilio_base_url(address);
    let about = NotificationAbout {
        project_id: Some(Uuid::parse_str(PROJ)?),
        user_on_call_log_timeline_id: Some(page),
        ..NotificationAbout::default()
    };
    let message = "API Outage".to_owned();
    let steps = [TwimlStep::Say { message }];
    let called = sender.make_call("+14155550100", "API Outage", &steps, &about);
    let called = called.await;
    assert!(called.sent, "{}", called.status_message);

    // Twilio reports to the address that the call gave it.
    let asked = asked.lock().clone();
    let form: HashMap<_, _> = url::form_urlencoded::parse(asked.as_bytes()).collect();
    let path = form["StatusCallback"].split('#').next().unwrap_or_default();
    let path = path.strip_prefix(&format!("{PUBLIC_BASE}/notification"));
    let path = path.ok_or("the address of another server")?;
    let routes = NotificationRouterState {
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        ..NotificationRouterState::default()
    };
    let routes = routes.with_pg_stores(w.pool.clone(), Arc::clone(&w.service), None);
    let routes = notification_router(Arc::new(routes));
    for (status, level) in [("ringing", RULE_1), ("failed", RULE_2)] {
        let report = Webhook::by("Twilio", "secret-1", path, &[("CallStatus", status)])?;
        let answer = routes.clone().oneshot(report.request()?).await?;
        assert_eq!(answer.status(), StatusCode::OK);
        let lines = w.lines(&run).await?;
        assert!(w.is_on(&run, level).await?, "{status}: {lines:?}");
    }
    Ok(())
}

/// A page that may still reach its person holds the level to its wait: Ada's rules email her
/// again in ten minutes.
#[tokio::test]
async fn a_level_with_a_notification_still_to_come_waits_for_it() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.looks_levels_again();
    w.email_again_after(ADA, 10).await?;
    let run = w.start().await?;
    let (ada_email, _) = w.notification_of(&run, ADA).await?;
    assert!(
        record_provider_report(
            &w.service,
            ada_email,
            "Error",
            "Delivery status: Bounced.",
            &PROVIDER_REPORT_MOVES_ON_FROM,
        )
        .await?
    );
    tokio::time::sleep(StdDuration::from_millis(500)).await;
    assert!(w.is_on(&run, RULE_1).await?);
    Ok(())
}

/// A token for the action links of `notification`, signed as the server signs it, with
/// `purpose`.
fn link_token(purpose: &str, notification: Uuid) -> Result<String, Box<dyn std::error::Error>> {
    Ok(ou_crypto::sign_hs256_jwt(
        &json!({
            "purpose": purpose,
            "notification": notification.to_string(),
            "exp": Utc::now().timestamp() + 3600,
        }),
        "test-secret",
    )?)
}

impl World {
    /// A custom channel's service's POST to an action link of `notification`, with `token`.
    async fn act_on(
        &self,
        notification: Uuid,
        action: &str,
        token: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/custom-notification-channel/page/{notification}/{action}?token={token}"
            ))
            .body(Body::empty())?;
        let response = self.app.clone().oneshot(request).await?;
        on_their_way::finish().await;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Gives Ada's team `permission` in the project.
    async fn grant_ada(&self, permission: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission")
               VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3, false)"#,
        )
        .bind(PROJ)
        .bind(TEAM)
        .bind(permission)
        .execute(&self.pool)
        .await
        .map(drop)
    }
}

/// A custom channel's Acknowledge link acknowledges Ada's page as its own Acknowledge link
/// does: the incident's feed says she acknowledged it. Only with the token of that
/// notification's action links: a page link's token, which a text message forwarded anywhere
/// carries, is refused, and so is the token of another notification. Pressed again, it says
/// the page was acknowledged already.
#[tokio::test]
async fn a_custom_channels_acknowledge_link_acknowledges_the_page_as_its_person() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.email_again_after(ADA, 10).await?;
    let run = w.start().await?;
    let (email, line) = w.notification_of(&run, ADA).await?;
    let text = insert_notification(&w.pool, &run, line, ADA, SMS, "Sent", Utc::now()).await?;
    let invalid = json!({ "message": CUSTOM_CHANNEL_INVALID_LINK_MESSAGE });
    for token in [
        link_token("on-call-page", text)?,
        link_token(CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE, Uuid::new_v4())?,
    ] {
        assert_eq!(
            w.act_on(text, "acknowledge", &token).await?,
            (StatusCode::UNPROCESSABLE_ENTITY, invalid.clone())
        );
    }
    // The page's email carries no action links: its own token acts on nothing.
    let not_a_channel_page = json!({ "message": CUSTOM_CHANNEL_NOT_A_CHANNEL_PAGE_MESSAGE });
    assert_eq!(
        w.act_on(
            email,
            "acknowledge",
            &link_token(CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE, email)?
        )
        .await?,
        (StatusCode::UNPROCESSABLE_ENTITY, not_a_channel_page)
    );
    assert_eq!(w.feed().await?.len(), 1, "nothing was acknowledged");

    let token = link_token(CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE, text)?;
    assert_eq!(
        w.act_on(text, "acknowledge", &token).await?,
        (
            StatusCode::OK,
            json!({ "action": "acknowledge", "result": "acknowledged", "message": "Acknowledged." })
        )
    );
    let feed = w.feed().await?;
    assert_eq!(feed.len(), 3, "{feed:?}");
    assert_eq!(
        feed[1],
        (
            format!(
                "**{}** acknowledged the page from on-call policy **{}** at **Level 1 of 2** via SMS.",
                person("Ada Lovelace", ADA),
                policy_link()
            ),
            GREEN.to_string()
        ),
        "{feed:?}"
    );
    assert_eq!(
        feed[2],
        (
            format!(
                "On-call policy **{}** stopped paging.\n\n{ADA_ACKNOWLEDGED}",
                policy_link()
            ),
            GREEN.to_string()
        ),
        "{feed:?}"
    );
    assert_eq!(
        w.act_on(text, "acknowledge", &token).await?,
        (
            StatusCode::OK,
            json!({
                "action": "acknowledge",
                "result": "alreadyAcknowledged",
                "message": "This page was already acknowledged.",
            })
        )
    );
    Ok(())
}

/// A custom channel's Escalate link passes Ada's page on: Grace, at the next level, is paged now
/// and not when Ada's level would have waited out its half hour.
#[tokio::test]
async fn a_custom_channels_escalate_link_passes_the_page_on() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.email_again_after(ADA, 10).await?;
    let run = w.start().await?;
    let (_, line) = w.notification_of(&run, ADA).await?;
    let call = insert_notification(&w.pool, &run, line, ADA, CALL, "Sent", Utc::now()).await?;
    assert_eq!(w.transports.sent.lock().len(), 1, "Ada's email");

    let token = link_token(CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE, call)?;
    let (status, body) = w.act_on(call, "escalate", &token).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["action"], "escalate");
    assert_eq!(body["result"], "escalated", "{body}");
    let said = body["message"].as_str().unwrap_or_default();
    assert_eq!(
        said.replace('\u{a0}', " "),
        "The policy is now paging DBA leads (Level 2 of 2): Grace Hopper."
    );
    assert_eq!(w.transports.sent.lock().len(), 2, "Grace's email went out");
    assert_eq!(w.feed().await?[1], ada_escalated("phone call"));
    // Ada passed it on: she cannot escalate it again.
    let (_, again) = w.act_on(call, "escalate", &token).await?;
    assert_eq!(again["result"], "notEscalated", "{again}");
    Ok(())
}

/// A custom channel's Resolve link resolves the incident as Ada, with what she may do in the
/// project: refused while she may not change its state, and done - by the state timeline row
/// the Dashboard writes, in her name - once her team may. Pressed again, it says the incident
/// was resolved already.
#[tokio::test]
async fn a_custom_channels_resolve_link_resolves_the_incident_as_its_person() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.state.set_record_service(Arc::clone(&w.service));
    let resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order",
               "isCreatedState", "isAcknowledgedState", "isResolvedState", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2::uuid, 'Resolved', 'resolved-1', '#16a34a', 3, false, false, true, 1,
               'System', now(), now())"#,
    )
    .bind(resolved)
    .bind(PROJ)
    .execute(&w.pool)
    .await?;
    w.email_again_after(ADA, 10).await?;
    let run = w.start().await?;
    let (_, line) = w.notification_of(&run, ADA).await?;
    let text = insert_notification(&w.pool, &run, line, ADA, SMS, "Sent", Utc::now()).await?;
    let token = link_token(CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE, text)?;
    let state_of_incident = || async {
        sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1::uuid"#,
        )
        .bind(INC_1)
        .fetch_one(&w.pool)
        .await
    };

    // Her team may read incidents, not change their state.
    w.grant_ada("ReadIncident").await?;
    let (status, body) = w.act_on(text, "resolve", &token).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message
                .starts_with("You do not have permission to resolve this incident.")),
        "{body}"
    );
    assert_ne!(state_of_incident().await?, Some(resolved));

    w.grant_ada("ProjectOwner").await?;
    assert_eq!(
        w.act_on(text, "resolve", &token).await?,
        (
            StatusCode::OK,
            json!({ "action": "resolve", "result": "resolved", "message": "Resolved." })
        )
    );
    assert_eq!(state_of_incident().await?, Some(resolved));
    let by: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "createdByUserId" FROM "IncidentStateTimeline"
           WHERE "incidentId" = $1::uuid AND "incidentStateId" = $2"#,
    )
    .bind(INC_1)
    .bind(resolved)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(by.map(|user| user.to_string()), Some(ADA.to_string()));
    assert_eq!(
        w.act_on(text, "resolve", &token).await?,
        (
            StatusCode::OK,
            json!({
                "action": "resolve",
                "result": "alreadyResolved",
                "message": "This incident was already resolved.",
            })
        )
    );
    Ok(())
}

/// A key pressed on a call that another provider than Twilio placed - Sinch, Azure
/// Communication Services, a SIP voice gateway - is answered by the incidents domain as one
/// pressed on Twilio's call: Ada's 1 on a call still ringing acknowledges her page, the
/// incident's feed says she did, and its step's channel list, which did not name the call the
/// dispatcher wrote, names it now. A second press changes nothing.
#[tokio::test]
async fn a_key_pressed_on_another_providers_call_answers_the_page_as_twilios_does() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.email_again_after(ADA, 10).await?;
    let run = w.start().await?;
    let (_, line) = w.notification_of(&run, ADA).await?;
    let call = insert_notification(&w.pool, &run, line, ADA, CALL, "Calling", Utc::now()).await?;
    assert_eq!(w.channels_of_line(&run, ADA).await?, Some(json!(["Email"])));
    let store = w.keypad_store();

    assert!(
        store
            .apply_on_call_keypad_digit(&call.to_string(), "1")
            .await?
    );
    assert_eq!(
        answered(&w.pool, call).await?,
        (Some("Acknowledged".to_string()), Some(true), true)
    );
    assert_eq!(
        w.channels_of_line(&run, ADA).await?,
        Some(json!(["Call", "Email"]))
    );
    let feed = w.feed().await?;
    assert_eq!(feed.len(), 3, "{feed:?}");
    assert_eq!(
        feed[1],
        (
            format!(
                "**{}** acknowledged the page from on-call policy **{}** at **Level 1 of 2** via phone call.",
                person("Ada Lovelace", ADA),
                policy_link()
            ),
            GREEN.to_string()
        ),
        "{feed:?}"
    );
    assert_eq!(
        feed[2],
        (
            format!(
                "On-call policy **{}** stopped paging.\n\n{ADA_ACKNOWLEDGED}",
                policy_link()
            ),
            GREEN.to_string()
        ),
        "{feed:?}"
    );
    for digit in ["1", "2"] {
        assert!(
            !store
                .apply_on_call_keypad_digit(&call.to_string(), digit)
                .await?
        );
    }
    Ok(())
}

/// Ada's 2 on a call another provider placed passes her page on, as on Twilio's call: Grace,
/// at the next level, is paged now.
#[tokio::test]
async fn a_two_pressed_on_another_providers_call_passes_the_page_on() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.email_again_after(ADA, 10).await?;
    let run = w.start().await?;
    let (_, line) = w.notification_of(&run, ADA).await?;
    let call = insert_notification(&w.pool, &run, line, ADA, CALL, "Sent", Utc::now()).await?;
    let store = w.keypad_store();
    assert_eq!(w.transports.sent.lock().len(), 1, "Ada's email");

    assert!(
        store
            .apply_on_call_keypad_digit(&call.to_string(), "2")
            .await?
    );
    on_their_way::finish().await;
    assert_eq!(w.transports.sent.lock().len(), 2, "Grace's email went out");
    assert_eq!(
        answered(&w.pool, call).await?,
        (Some("Passed On".to_string()), None, false)
    );
    assert_eq!(w.feed().await?[1], ada_escalated("phone call"));
    assert_eq!(
        w.channels_of_line(&run, ADA).await?,
        Some(json!(["Call", "Email"]))
    );
    assert!(
        !store
            .apply_on_call_keypad_digit(&call.to_string(), "2")
            .await?
    );
    Ok(())
}

// A direct page: a workflow's Page step pages people, teams and on-call schedules with no
// policy behind the page (Node's `startDirectPage`).

const WORKFLOW: &str = "cccccccc-cccc-4ccc-8ccc-ccccccccccc1";
/// A person who is not a member of the project.
const LINUS: &str = "44444444-4444-4444-8444-444444444444";

/// What a direct page's run says of itself: its policy, status, status message, workflow and
/// incident.
type RunRow = (
    Option<Uuid>,
    String,
    String,
    Option<Uuid>,
    Option<String>,
    Option<Uuid>,
);

fn users(ids: &[&str]) -> DirectPageTargets {
    DirectPageTargets {
        user_ids: ids.iter().map(|id| (*id).to_string()).collect(),
        ..DirectPageTargets::default()
    }
}

impl World {
    /// Adds the person who is not a member of the project.
    async fn add_linus(&self) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType",
                   "createdAt", "updatedAt")
               VALUES ($1::uuid, 'Linus', 'linus@example.com', 'linus-3', 1, 'System', now(), now())"#,
        )
        .bind(LINUS)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Pages `targets` about the incident directly, as the workflow "Escalate outages" does.
    async fn page_directly(
        &self,
        targets: DirectPageTargets,
    ) -> Result<DirectPageRun, DomainError> {
        let run = self
            .engine
            .start_direct_page(DirectPageRequest {
                project_id: PROJ.to_string(),
                about: DirectPageAbout::Incident {
                    id: INC_1.to_string(),
                },
                title: "API Outage".to_string(),
                targets,
                asked: DirectPageAsk::default(),
                workflow: Some(DirectPageWorkflow {
                    id: WORKFLOW.to_string(),
                    name: "Escalate outages".to_string(),
                }),
                is_observer_page: false,
            })
            .await;
        on_their_way::finish().await;
        run
    }

    async fn run_row(&self, run_id: &str) -> Result<RunRow, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "onCallDutyPolicyId", "status", "statusMessage", "triggeredByWorkflowId",
                   "triggeredByWorkflowName", "triggeredByIncidentId"
               FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1::uuid"#,
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await
    }

    /// The run's pages: whom each pages, its status, the line it names and its team.
    async fn pages_of(
        &self,
        run_id: &str,
    ) -> Result<Vec<(Uuid, String, Uuid, Option<Uuid>)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "userId", "status", "onCallDutyPolicyExecutionLogTimelineId",
                   "userBelongsToTeamId"
               FROM "UserOnCallLog"
               WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "deletedAt" IS NULL
               ORDER BY "userId" ASC"#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
    }

    /// The team each line of the run names, by the person it is about.
    async fn line_teams(&self, run_id: &str) -> Result<Vec<(Uuid, Option<Uuid>)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "alertSentToUserId", "userBelongsToTeamId"
               FROM "OnCallDutyPolicyExecutionLogTimeline"
               WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "alertSentToUserId" IS NOT NULL
               ORDER BY "alertSentToUserId" ASC, "userBelongsToTeamId" ASC NULLS LAST"#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
    }

    async fn count(&self, table: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}""#
        )))
        .fetch_one(&self.pool)
        .await
    }
}

#[tokio::test]
async fn a_workflows_direct_page_reaches_the_person_through_their_rules() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let run = w.page_directly(users(&[ADA])).await?;
    let ada = Uuid::parse_str(ADA)?;
    assert_eq!(
        run.outcome
            .paged
            .iter()
            .map(|paged| paged.user_id.as_str())
            .collect::<Vec<_>>(),
        vec![ADA],
        "{:?}",
        run.outcome
    );
    assert!(run.outcome.not_paged.is_empty(), "{:?}", run.outcome);

    // Her email rule paged her.
    let sent = w.transports.sent.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, format!("{ADA}@oncall.example.com"));

    // The run names no policy, pages, and names the workflow that started it.
    assert_eq!(
        w.run_row(&run.execution_log_id).await?,
        (
            None,
            "Executing".to_string(),
            "1 person was paged.".to_string(),
            Some(Uuid::parse_str(WORKFLOW)?),
            Some("Escalate outages".to_string()),
            Some(Uuid::parse_str(INC_1)?),
        )
    );

    // Her line says the page went out; her page names that line, and so does the notification
    // her rule sent.
    let lines = w.lines(&run.execution_log_id).await?;
    assert_eq!(
        lines
            .iter()
            .map(|(user, status, _)| (*user, status.as_str()))
            .collect::<Vec<_>>(),
        vec![(Some(ada), "Notification Sent")]
    );
    let pages = w.pages_of(&run.execution_log_id).await?;
    assert_eq!(pages.len(), 1, "{pages:?}");
    let (user, status, line, team) = &pages[0];
    assert_eq!((*user, status.as_str(), *team), (ada, "Completed", None));
    let (_, notification_line) = w.notification_of(&run.execution_log_id, ADA).await?;
    assert_eq!(notification_line, *line);

    // The incident's feed says the workflow paged her, and how.
    assert_eq!(
        w.feed().await?,
        vec![(
            format!(
                "Workflow **Escalate outages** is paging **{}** via email.",
                person("Ada Lovelace", ADA)
            ),
            GREEN.to_string()
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_direct_page_of_a_team_reaches_each_member_once_as_a_member() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // The team, and Ada named again: she is paged once.
    let run = w
        .page_directly(DirectPageTargets {
            user_ids: vec![ADA.to_string()],
            team_ids: vec![TEAM.to_string()],
            schedule_ids: Vec::new(),
        })
        .await?;
    let (ada, grace, team) = (
        Uuid::parse_str(ADA)?,
        Uuid::parse_str(GRACE)?,
        Uuid::parse_str(TEAM)?,
    );
    let mut paged: Vec<(String, Option<String>)> = run
        .outcome
        .paged
        .iter()
        .map(|paged| (paged.user_id.clone(), paged.team_id.clone()))
        .collect();
    paged.sort();
    assert_eq!(
        paged,
        vec![
            (ADA.to_string(), Some(TEAM.to_string())),
            (GRACE.to_string(), Some(TEAM.to_string())),
        ]
    );
    assert_eq!(w.transports.sent.lock().len(), 2, "one email each");
    assert_eq!(
        w.run_row(&run.execution_log_id).await?.2,
        "2 people were paged."
    );

    // Each page and the line it names say the team; Ada's second naming is a line of its own.
    let pages = w.pages_of(&run.execution_log_id).await?;
    assert_eq!(
        pages
            .iter()
            .map(|(user, status, _, team)| (*user, status.as_str(), *team))
            .collect::<Vec<_>>(),
        vec![
            (ada, "Completed", Some(team)),
            (grace, "Completed", Some(team)),
        ]
    );
    assert_eq!(
        w.line_teams(&run.execution_log_id).await?,
        vec![(ada, Some(team)), (ada, None), (grace, Some(team))]
    );
    let lines = w.lines(&run.execution_log_id).await?;
    assert!(
        lines.contains(&(
            Some(ada),
            "Skipped".to_string(),
            "Skipped because notification sent to this user already.".to_string()
        )),
        "{lines:?}"
    );
    let feed = w.feed().await?;
    assert!(
        feed.contains(&(
            format!(
                "Workflow **Escalate outages** is paging **{}** via email, as a member of **SRE**.",
                person("Grace Hopper", GRACE)
            ),
            GREEN.to_string()
        )),
        "{feed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_direct_page_that_reaches_nobody_says_why_and_ends_at_once() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.add_linus().await?;
    let run = w.page_directly(users(&[LINUS])).await?;
    assert!(run.outcome.paged.is_empty(), "{:?}", run.outcome);
    assert_eq!(
        run.outcome.not_paged,
        vec![DirectPageNotPaged {
            reason: DirectPageNotPagedReason::NotAProjectMember,
            user_id: Some(LINUS.to_string()),
            team_id: None,
            schedule_id: None,
            away_until: None,
        }]
    );
    let (_, status, message, ..) = w.run_row(&run.execution_log_id).await?;
    assert_eq!(
        (status.as_str(), message.as_str()),
        ("Execution Completed - No One Notified", "Nobody was paged.")
    );
    assert_eq!(
        w.lines(&run.execution_log_id).await?,
        vec![(
            Some(Uuid::parse_str(LINUS)?),
            "Skipped".to_string(),
            "Skipped because this user is not a member of the project.".to_string()
        )]
    );
    assert!(w.pages_of(&run.execution_log_id).await?.is_empty());
    assert!(w.transports.sent.lock().is_empty());

    // A page that names nobody is refused before anything is written.
    let runs_before = w.count("OnCallDutyPolicyExecutionLog").await?;
    let refused = w.page_directly(DirectPageTargets::default()).await;
    assert!(
        matches!(&refused, Err(DomainError::BadData(message)) if message == "A page needs somebody to page: a person, a team or an on-call schedule."),
        "{refused:?}"
    );
    assert_eq!(w.count("OnCallDutyPolicyExecutionLog").await?, runs_before);
    Ok(())
}

#[tokio::test]
async fn a_page_that_could_not_be_written_is_reported_and_its_run_says_why() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // The database refuses every page now.
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_pages() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION 'pages are refused'; END $$ LANGUAGE plpgsql;
           CREATE TRIGGER refuse_pages BEFORE INSERT ON "UserOnCallLog"
           FOR EACH ROW EXECUTE FUNCTION refuse_pages();"#,
    )
    .execute(&w.pool)
    .await?;
    let refused = w.page_directly(users(&[ADA])).await;
    assert!(
        matches!(refused, Err(DomainError::ServiceUnavailable(_))),
        "a page that was never written was answered {refused:?}"
    );

    // Its run is over, and says why, rather than paging until it is timed out.
    let (status, message): (String, String) = sqlx::query_as(
        r#"SELECT "status", "statusMessage" FROM "OnCallDutyPolicyExecutionLog"
           WHERE "triggeredByWorkflowId" = $1::uuid"#,
    )
    .bind(WORKFLOW)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(
        (status.as_str(), message.as_str()),
        (
            "Error",
            "Error occurred while paging the people this page names."
        )
    );
    assert!(w.transports.sent.lock().is_empty());

    // A page about a record that is not there is refused as the run is written: nothing is.
    let missing = w
        .engine
        .start_direct_page(DirectPageRequest {
            project_id: PROJ.to_string(),
            about: DirectPageAbout::Alert {
                id: Uuid::new_v4().to_string(),
            },
            title: "Gone".to_string(),
            targets: users(&[GRACE]),
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await;
    on_their_way::finish().await;
    assert!(missing.is_err(), "{missing:?}");
    assert_eq!(w.count("OnCallDutyPolicyExecutionLog").await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_direct_page_of_somebody_paged_already_is_merged_into_that_page() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // Ada's rules email her again after ten minutes, so her page stays open until she answers.
    w.email_again_after(ADA, 10).await?;
    let policy_run = w.start().await?;
    assert_eq!(w.transports.sent.lock().len(), 1);

    let run = w.page_directly(users(&[ADA])).await?;
    // She is told once: her page here stands on the policy's, which is paging her already.
    assert_eq!(w.transports.sent.lock().len(), 1);
    assert_eq!(run.outcome.paged.len(), 1, "{:?}", run.outcome);
    assert_eq!(
        run.outcome.paged[0].already_paged_by_execution_log_id,
        Some(policy_run)
    );
    assert_eq!(
        w.run_row(&run.execution_log_id).await?.2,
        "1 person was paged."
    );
    assert_eq!(
        w.lines(&run.execution_log_id).await?,
        vec![(
            Some(Uuid::parse_str(ADA)?),
            "Already Paged".to_string(),
            "Already paged about this by Payments, so not paged again.".to_string()
        )]
    );
    Ok(())
}

#[tokio::test]
async fn a_policys_page_of_somebody_a_workflow_paged_names_the_workflow() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    w.email_again_after(ADA, 10).await?;
    w.page_directly(users(&[ADA])).await?;
    assert_eq!(w.transports.sent.lock().len(), 1);

    let policy_run = w.start().await?;
    assert_eq!(
        w.transports.sent.lock().len(),
        1,
        "Ada is not emailed twice"
    );
    let lines = w.lines(&policy_run).await?;
    assert!(
        lines.contains(&(
            Some(Uuid::parse_str(ADA)?),
            "Already Paged".to_string(),
            "Already paged about this through the workflow Escalate outages, so not paged again."
                .to_string()
        )),
        "{lines:?}"
    );
    Ok(())
}

// How the worker ends a direct page nobody answers (Node's `endDirectPageIfItsPagesAreOver`).

impl World {
    /// How the server draws the messages that follow runs.
    fn run_messages(&self) -> RunMessageConfig {
        RunMessageConfig {
            messaging: Some(Arc::new(self.workspaces.clone()) as Arc<dyn WorkspaceMessaging>),
            dashboard_url: DashboardUrl::new(true, HOST),
        }
    }

    /// Brings the message of the run up to date, as after each of its steps.
    async fn draw(&self, run_id: &str) -> TestResult {
        let run_id = Uuid::parse_str(run_id)?;
        refresh_on_call_policy_run_message_now(&self.pool, run_id, &self.run_messages()).await?;
        Ok(())
    }

    /// A minute of `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` at `now`, as the
    /// worker runs it, sharing the World's cache so `OnCallRunStartedFeedPending` markers flow
    /// between writers and the worker just as they do over Valkey in production.
    async fn tick_runs(&self, now: DateTime<Utc>) -> Result<PendingRunsExecuted, DomainError> {
        let run_messages = self.run_messages();
        let done = execute_pending_runs(
            ExecutePendingDeps {
                pool: &self.pool,
                cache: self.cache.as_ref(),
                oncall_store: Arc::clone(&self.store),
                dispatcher: Arc::clone(&self.dispatcher),
                run_message_config: &run_messages,
            },
            now,
            &|| false,
        )
        .await;
        on_their_way::finish().await;
        done
    }

    /// The alert's on-call feed entries, oldest first: what each says, and its colour.
    async fn alert_feed(&self, alert_id: Uuid) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "AlertFeed"
               WHERE "alertId" = $1 AND "alertFeedEventType" = 'OnCallPolicy'
               ORDER BY "postedAt" ASC, "createdAt" ASC, "_id" ASC"#,
        )
        .bind(alert_id)
        .fetch_all(&self.pool)
        .await
    }

    /// An incident's on-call feed entries for any incident ID.
    async fn incident_feed_for(
        &self,
        incident_id: Uuid,
    ) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "displayColor" FROM "IncidentFeed"
               WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'OnCallPolicy'
               ORDER BY "postedAt" ASC, "createdAt" ASC, "_id" ASC"#,
        )
        .bind(incident_id)
        .fetch_all(&self.pool)
        .await
    }

    /// The notification stores, asking the incidents domain what a key answers, as on the server.
    fn keypad_store(&self) -> PgNotificationDataStore {
        PgNotificationDataStore::new(self.pool.clone(), Arc::clone(&self.service))
            .with_keypad_answers(self.keypad_answers())
    }

    fn keypad_answers(&self) -> OnCallKeypadAnswersRelay {
        let answers = OnCallKeypadAnswersRelay::default();
        answers.fill(Arc::new(DomainKeypadAnswers::new(Arc::clone(&self.state))));
        answers
    }

    /// A relay pre-filled with this World's `PagingFeed`, mirroring `ou-app` wiring.
    fn run_feed_relay(&self) -> OnCallRunFeedRelay {
        let relay = OnCallRunFeedRelay::default();
        relay.fill(Arc::new(self.feed.clone()));
        relay
    }

    /// A minute of `UserOnCallLog:ExecutePendingExecutions` at `now`: the notifications each
    /// person's rules have due by then go out.
    async fn tick_pages(&self, now: DateTime<Utc>) -> Result<UserOnCallPendingReport, DomainError> {
        let cache = LocalCacheBackend::new(100);
        let done = execute_pending_user_on_call_logs(
            UserOnCallPendingDeps {
                pool: &self.pool,
                service: &self.service,
                cache: &cache,
                dispatcher: &self.live,
            },
            now,
            &|| false,
        )
        .await;
        on_their_way::finish().await;
        done
    }

    /// When the run's paging started, as it recorded it.
    async fn paging_started_at(
        &self,
        run_id: &str,
    ) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        let at: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "lastEscalationRuleExecutedAt" FROM "OnCallDutyPolicyExecutionLog"
               WHERE "_id" = $1::uuid"#,
        )
        .bind(run_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(at.ok_or("the run recorded no paging start")?)
    }

    /// The run's status and status message.
    async fn run_status(&self, run_id: &str) -> Result<(String, String), sqlx::Error> {
        let (_, status, message, ..) = self.run_row(run_id).await?;
        Ok((status, message))
    }

    /// Whom each of the run's pages is for, and its status.
    async fn page_statuses(&self, run_id: &str) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        Ok(self
            .pages_of(run_id)
            .await?
            .into_iter()
            .map(|(user, status, ..)| (user, status))
            .collect())
    }
}

fn paging(people: &str) -> (String, String) {
    ("Executing".to_string(), people.to_string())
}

fn ended_with_nobody_acknowledging() -> (String, String) {
    (
        "Execution Completed".to_string(),
        "Execution completed.".to_string(),
    )
}

#[tokio::test]
async fn a_direct_page_nobody_answers_ends_half_an_hour_in_once_its_pages_are_over() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let run = w.page_directly(users(&[ADA])).await?;
    let id = run.execution_log_id;
    // Her one rule emailed her at once: her page is over.
    assert_eq!(
        w.page_statuses(&id).await?,
        vec![(Uuid::parse_str(ADA)?, "Completed".to_string())]
    );
    let started_at = w.paging_started_at(&id).await?;

    // Nobody has had half an hour to acknowledge yet: the run goes on paging.
    let tick = w
        .tick_runs(started_at + Duration::minutes(30) - Duration::seconds(1))
        .await?;
    assert_eq!(
        (tick.ended, tick.skipped, tick.failed),
        (0, 1, 0),
        "{tick:?}"
    );
    assert_eq!(w.run_status(&id).await?, paging("1 person was paged."));

    // Half an hour in, nobody has: it ends, in the words of a policy's run that went through
    // every rule.
    let tick = w.tick_runs(started_at + Duration::minutes(30)).await?;
    assert_eq!((tick.ended, tick.failed), (1, 0), "{tick:?}");
    assert_eq!(w.run_status(&id).await?, ended_with_nobody_acknowledging());
    // The incident's feed says so, naming the workflow that started the page (#15908,
    // `getDirectPageStatusMarkdown`): once, after the entry of Ada's page.
    let stopped = (
        "Workflow **Escalate outages** stopped paging: nobody acknowledged.".to_string(),
        GREEN.to_string(),
    );
    let feed = w.feed().await?;
    assert_eq!(feed.last(), Some(&stopped), "{feed:?}");

    // It is over: the next minute does not read it again, and nobody was paged twice.
    let tick = w.tick_runs(started_at + Duration::minutes(31)).await?;
    assert_eq!(tick, PendingRunsExecuted::default());
    assert_eq!(w.transports.sent.lock().len(), 1);
    assert_eq!(
        w.feed()
            .await?
            .iter()
            .filter(|entry| **entry == stopped)
            .count(),
        1
    );
    Ok(())
}

/// The workflows that wait for a policy's run start as the run is made, "Started" already, and
/// each time the server moves it on by itself, handed what changed: those that watch its status,
/// as the shipped "Tell Slack when an on-call policy changes status" does, when that did, and
/// none in a minute that moves nothing.
#[tokio::test]
async fn every_step_of_a_run_starts_the_workflows_that_wait_for_it() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let runs = "OnCallDutyPolicyExecutionLog";
    let run = w.start().await?;
    assert_eq!(w.told.created(runs), [run.as_str()]);
    let changes_of = |column: &str| -> Vec<Value> {
        (w.told.updated(runs).iter())
            .filter_map(|(_, columns)| columns.get(column).cloned())
            .collect()
    };
    assert_eq!(changes_of("status"), ["Executing"]);
    assert_eq!(changes_of("lastExecutedEscalationRuleId"), [RULE_1]);

    let started_at = w.paging_started_at(&run).await?;
    let steps = w.told.updated(runs).len();
    w.tick_runs(started_at + Duration::minutes(29)).await?;
    assert_eq!(w.told.updated(runs).len(), steps);
    // Nobody answered: the next level is paged and, after it, the run ends.
    w.tick_runs(started_at + Duration::minutes(30)).await?;
    assert_eq!(changes_of("lastExecutedEscalationRuleId"), [RULE_1, RULE_2]);
    assert_eq!(changes_of("status"), ["Executing"]);
    w.tick_runs(started_at + Duration::minutes(60)).await?;
    assert_eq!(changes_of("status"), ["Executing", "Execution Completed"]);
    assert!(w
        .told
        .updated(runs)
        .iter()
        .all(|(record, _)| *record == run));
    assert_eq!(w.told.created(runs), [run]);
    Ok(())
}

#[tokio::test]
async fn a_direct_page_stays_open_while_a_page_of_it_is_still_going_out() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // Ada's rules email her again an hour after she is paged; Grace's one rule emails her at once.
    w.email_again_after(ADA, 60).await?;
    let run = w.page_directly(users(&[ADA, GRACE])).await?;
    let id = run.execution_log_id;
    let (ada, grace) = (Uuid::parse_str(ADA)?, Uuid::parse_str(GRACE)?);
    let mut pages = w.page_statuses(&id).await?;
    pages.sort();
    assert_eq!(
        pages,
        vec![
            (ada, "Executing".to_string()),
            (grace, "Completed".to_string())
        ]
    );
    let started_at = w.paging_started_at(&id).await?;

    // Half an hour in, Ada's page is still going out: the run stays open.
    let tick = w.tick_runs(started_at + Duration::minutes(30)).await?;
    assert_eq!((tick.ended, tick.failed), (0, 0), "{tick:?}");
    assert_eq!(w.run_status(&id).await?, paging("2 people were paged."));

    // An hour in, her rules send their second email, and her page is over: so is the run.
    let sent = w.tick_pages(started_at + Duration::minutes(61)).await?;
    assert_eq!(sent.completed, 1, "{sent:?}");
    assert_eq!(w.transports.sent.lock().len(), 3);
    assert_eq!(
        w.page_statuses(&id)
            .await?
            .into_iter()
            .find(|(user, _)| *user == ada),
        Some((ada, "Completed".to_string()))
    );
    let tick = w.tick_runs(started_at + Duration::minutes(61)).await?;
    assert_eq!((tick.ended, tick.failed), (1, 0), "{tick:?}");
    assert_eq!(w.run_status(&id).await?, ended_with_nobody_acknowledging());
    Ok(())
}

#[tokio::test]
async fn a_direct_page_merged_into_an_open_page_stays_open_while_that_page_is() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // Ada's rules email her again an hour after she is paged, so the policy's page of her is open
    // that long; her page here is merged into it, and waits on it.
    w.email_again_after(ADA, 60).await?;
    w.start().await?;
    let run = w.page_directly(users(&[ADA])).await?;
    let id = run.execution_log_id;
    assert_eq!(
        w.page_statuses(&id).await?,
        vec![(Uuid::parse_str(ADA)?, "Already Paged".to_string())]
    );
    let started_at = w.paging_started_at(&id).await?;

    // Half an hour in, it still waits on the policy's page - it pages her itself should that one
    // end without her answer - so the run stays open.
    let tick = w.tick_runs(started_at + Duration::minutes(30)).await?;
    assert_eq!(tick.failed, 0, "{tick:?}");
    assert_eq!(w.run_status(&id).await?, paging("1 person was paged."));
    Ok(())
}

// ---------------------------------------------------------------------------
// #15932: Every on-call run's start and ending reach its record's feed —
// phone keypad (ou-notifications), monitor take-over (ou-monitor), OneUptime
// AI (ou-ai), waiting runs started early (WaitingRunsOnRecordChange), page
// again (PageAgainAfterAcknowledgementTimeout), and failed start recovery
// (OnCallRunStartedFeedPending).
// ---------------------------------------------------------------------------

/// The incident's feed says that the policy stopped paging because Ada acknowledged, once for
/// each of her answers, whichever route of the notifications crate heard the key.
#[tokio::test]
async fn a_key_answers_the_page_whichever_route_hears_it() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let stopped = (
        format!(
            "On-call policy **{}** stopped paging.\n\n{ADA_ACKNOWLEDGED}",
            policy_link()
        ),
        GREEN.to_string(),
    );
    let stops = || async {
        let feed = w.feed().await?;
        Ok::<_, sqlx::Error>(feed.iter().filter(|entry| **entry == stopped).count())
    };

    // The route of the calls Sinch, Azure Communication Services and a SIP gateway place.
    w.email_again_after(ADA, 10).await?;
    let run_1 = w.start().await?;
    let (item_1, _) = w.notification_of(&run_1, ADA).await?;
    let data_store = w.keypad_store();
    assert!(
        data_store
            .apply_on_call_keypad_digit(&item_1.to_string(), "1")
            .await?
    );
    assert_eq!(stops().await?, 1, "{:?}", w.feed().await?);

    // The address that Twilio posts the keys of its calls to.
    let run_2 = w.start().await?;
    let (item_2, _) = w.notification_of(&run_2, ADA).await?;
    let answers = json!({
        "1": { "sayMessage": "Thank you. Good bye." },
        "default": { "sayMessage": "Invalid input. Good bye." },
    });
    let answers = answers.as_object().ok_or("no answers")?;
    let page = item_2.to_string();
    let token = sign_keypad_token("test-secret", Some(&page), answers, None, None, Utc::now());
    let token = token.ok_or("no token")?;
    let script = format!(
        r#"<Gather action="https://{HOST}/api/user-notification-log-timeline/call/gather-input/{page}?{KEYPAD_TOKEN_PARAM}={token}">"#
    );
    let accounts = InMemoryTwilioAccounts::new();
    accounts.set_server_account(Some(TwilioSigner {
        account_sid: "AC1".to_string(),
        auth_token: "token".to_string(),
    }));
    let checks = TwilioCallbackChecks::in_process(Arc::new(accounts));
    w.state.set_twilio_checks(Arc::new(checks));
    let (status, said) = press(&w.state, &script, "1", ("AC1", "token"))
        .await
        .map_err(|error| error.to_string())?;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(stops().await?, 2, "{:?}", w.feed().await?);
    Ok(())
}

#[tokio::test]
async fn monitor_takeover_and_ai_writers_tell_the_records_feed() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let relay = w.run_feed_relay();
    let proj_uuid = Uuid::parse_str(PROJ)?;
    let policy_uuid = Uuid::parse_str(POLICY)?;
    let inc_uuid = Uuid::parse_str(INC_1)?;
    let ada_uuid = Uuid::parse_str(ADA)?;

    // 1. Monitor take-over (`ou-monitor::records::MonitorRecords`): open an incident with a
    //    bare `PgService` (no domain hooks so `onCallPoliciesStartedAt` stays NULL and take-over
    //    inserts the run directly), and confirm the new incident's feed gets "started paging."
    let monitor_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Operational', 'operational-1', '#22c55e', true, false, 1, 1, 'System', now(), now())"#,
    )
    .bind(monitor_status_id)
    .bind(proj_uuid)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Checkout API', 'checkout-api-1', 'Website', $3, 1, 'System', now(), now())"#,
    )
    .bind(monitor_id)
    .bind(proj_uuid)
    .bind(monitor_status_id)
    .execute(&w.pool)
    .await?;

    // Minimal Incident default hook (fills `currentIncidentStateId` & `slug`, deliberately
    // omitting on-call scheduling so `onCallPoliciesStartedAt` stays NULL and `MonitorRecords`'
    // take-over inserts the `OnCallDutyPolicyExecutionLog` directly, mirroring standalone workers).
    struct TakeoverIncidentDefaults;
    #[async_trait]
    impl ModelHooks for TakeoverIncidentDefaults {
        async fn on_before_create(
            &self,
            _ctx: HookContext<'_>,
            mut create_by: CreateBy,
        ) -> Result<OnCreate, DbError> {
            create_by
                .data
                .entry("currentIncidentStateId".to_string())
                .or_insert_with(|| json!(INC_STATE));
            create_by
                .data
                .entry("slug".to_string())
                .or_insert_with(|| json!(format!("takeover-{}", Uuid::new_v4())));
            Ok(OnCreate::new(create_by))
        }
    }
    let mut takeover_hooks = PgHookRegistry::new();
    takeover_hooks.register("Incident", Arc::new(TakeoverIncidentDefaults))?;
    let takeover_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(w.pool.clone(), None)),
        PgServiceConfig {
            hooks: takeover_hooks,
            ..PgServiceConfig::default()
        },
    ));
    let monitor_records = MonitorRecords::new(w.pool.clone(), takeover_service, &EnvSource::new())
        .with_run_feed(relay.clone());
    let identity = MonitorIdentity {
        id: monitor_id.to_string(),
        name: Some("Checkout API".to_string()),
        description: None,
        slug: Some("checkout-api-1".to_string()),
        monitor_type: "Website".to_string(),
    };
    let resources = MonitorRecordResources::for_evaluation(None);
    let criteria = json!({
        "createIncidents": true,
        "incidents": [{
            "id": "tpl-1",
            "title": "Checkout down",
            "description": "5xx spike",
            "incidentSeverityId": INC_SEV,
            "onCallPolicyIds": [POLICY],
        }]
    })
    .as_object()
    .cloned()
    .ok_or("criteria must be a JSON object")?;
    let check = json!({});
    let opening = Opening {
        monitor: &identity,
        monitor_id,
        project_id: proj_uuid,
        criteria: &criteria,
        root_cause: "Monitor offline",
        check: &check,
        resources: &resources,
    };
    let opened = monitor_records
        .open_for_criteria(
            RecordKind::Incident,
            opening,
            &[],
            &DependencySuppression::default(),
        )
        .await;
    assert_eq!(
        opened.len(),
        1,
        "expected monitor take-over to open 1 incident"
    );
    let takeover_inc = opened[0];
    let takeover_feed = w.incident_feed_for(takeover_inc).await?;
    assert_eq!(
        takeover_feed,
        vec![(
            format!("On-call policy **{}** started paging.", policy_link()),
            YELLOW.to_string(),
        )],
        "monitor take-over must write the started paging entry once"
    );

    // 2. Waiting run recovery (`recover_waiting_run` called by monitor take-over when an
    //    existing Waiting run lacks its "is not paging yet" entry): writes once, never twice.
    let waiting_run = Uuid::new_v4();
    let future_start = Utc::now() + Duration::hours(4);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "pagingStartsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, 'Waiting',
                   'Waiting for working hours. Paging starts Mon 09:00 (UTC).',
                   'Incident Created', $5, 1, 'System', now(), now())"#,
    )
    .bind(waiting_run)
    .bind(proj_uuid)
    .bind(policy_uuid)
    .bind(inc_uuid)
    .bind(future_start)
    .execute(&w.pool)
    .await?;
    relay.recover_waiting_run(waiting_run).await;
    relay.recover_waiting_run(waiting_run).await;
    let waiting_entry = (
        format!(
            "On-call policy **{}** is not paging yet. Waiting for working hours. Paging starts Mon 09:00 (UTC).",
            policy_link()
        ),
        "#3b82f6".to_string(),
    );
    let inc_feed = w.feed().await?;
    assert_eq!(
        inc_feed.iter().filter(|e| **e == waiting_entry).count(),
        1,
        "recover_waiting_run must write the waiting entry exactly once: {inc_feed:?}"
    );

    // 3. OneUptime AI toolbox `page_on_call_policy`: writes through `PgService` so the
    //    `OnCallDutyPolicyExecutionLog` create hook records the start entry exactly once.
    let ada_props = InteractionProps {
        tenant_id: Some(PROJ.to_string()),
        user_id: Some(ADA.to_string()),
        user_tenant_access_permission: HashMap::from([(
            PROJ.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    };
    let tools = PgClickHouseToolExecutor::new(
        w.pool.clone(),
        None,
        ToolCallerContext {
            project_id: proj_uuid,
            user_id: Some(ada_uuid),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(Arc::clone(&w.service), ada_props);
    let mut tool_args = Map::new();
    tool_args.insert("onCallDutyPolicyId".to_string(), json!(POLICY));
    tool_args.insert("incidentId".to_string(), json!(INC_1));
    let tool_outcome = tools
        .execute_observability_tool(PROJ, "page_on_call_policy", &tool_args)
        .await?;
    assert!(
        tool_outcome.success && tool_outcome.text.starts_with("Paged on-call policy "),
        "{tool_outcome:?}"
    );
    let ai_tool_entry = (
        format!("started on-call policy **{}**.", policy_link()),
        YELLOW.to_string(),
    );
    let inc_feed = w.feed().await?;
    assert_eq!(
        inc_feed.iter().filter(|e| **e == ai_tool_entry).count(),
        1,
        "AI toolbox page_on_call_policy must write the start entry once: {inc_feed:?}"
    );
    let ai_actor: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "feedInfoInMarkdown" = $2"#,
    )
    .bind(inc_uuid)
    .bind(&ai_tool_entry.0)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(ai_actor, Some(ada_uuid));

    // 4. OneUptime AI "Page now" hold release (`release_first_responder_holds_in_pg_with_feed`):
    //    writes the "started paging early" entry immediately and never duplicates on worker tick.
    let ai_held_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "pagingStartsAt", "aiHoldOutcome",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, 'Waiting',
                   'Waiting for OneUptime AI. Paging starts 02:10 (UTC) unless it resolves this.',
                   'Incident Created', $5, 'Holding', 1, 'System', now(), now())"#,
    )
    .bind(ai_held_run)
    .bind(proj_uuid)
    .bind(policy_uuid)
    .bind(inc_uuid)
    .bind(future_start)
    .execute(&w.pool)
    .await?;
    let released = release_first_responder_holds_in_pg_with_feed(
        &w.pool,
        proj_uuid,
        false,
        inc_uuid,
        "Page now pressed",
        Utc::now(),
        Some(&relay),
    )
    .await?;
    assert_eq!(released, 1);
    let early_entry = (
        format!(
            "On-call policy **{}** started paging early. Page now pressed.",
            policy_link()
        ),
        YELLOW.to_string(),
    );
    let inc_feed = w.feed().await?;
    assert_eq!(
        inc_feed.iter().filter(|e| **e == early_entry).count(),
        1,
        "AI hold release must immediately write started-early entry once: {inc_feed:?}"
    );
    // Running the worker next must NOT duplicate the started-early entry.
    w.tick_runs(Utc::now() + Duration::seconds(5)).await?;
    let inc_feed_after = w.feed().await?;
    assert_eq!(
        inc_feed_after.iter().filter(|e| **e == early_entry).count(),
        1,
        "worker tick must not duplicate AI hold release entry: {inc_feed_after:?}"
    );
    Ok(())
}

#[tokio::test]
async fn waiting_run_started_early_on_record_change_writes_early_reason_and_skips_protected_runs(
) -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let proj_uuid = Uuid::parse_str(PROJ)?;
    let policy_uuid = Uuid::parse_str(POLICY)?;

    // Seed Alert states, Low & Critical severities, an archived policy, a "P1 alerts" rule
    // (Right Away for Critical), and an Alert currently at Low severity.
    let alert_state_open = Uuid::new_v4();
    let sev_low = Uuid::new_v4();
    let sev_p1 = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let archived_policy = Uuid::new_v4();
    let p1_rule_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Triggered', '#dc2626', 1, true, false, false, 1, 'System', now(), now())"#,
    )
    .bind(alert_state_open)
    .bind(proj_uuid)
    .execute(&w.pool)
    .await?;
    for (sev_id, name, slug, order) in [
        (sev_low, "Low", "low-1", 3),
        (sev_p1, "Critical", "crit-1", 1),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, '#dc2626', $5, 1, 'System', now(), now())"#,
        )
        .bind(sev_id)
        .bind(proj_uuid)
        .bind(name)
        .bind(slug)
        .bind(order)
        .execute(&w.pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "isArchived", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Retired', 'retired-1', true, 1, 'System', now(), now())"#,
    )
    .bind(archived_policy)
    .bind(proj_uuid)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "description", "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'High latency', 'p99 elevated', $3, $4, 1, 'ALT-1', 1, 'System', now(), now())"#,
    )
    .bind(alert_id)
    .bind(proj_uuid)
    .bind(alert_state_open)
    .bind(sev_low)
    .execute(&w.pool)
    .await?;
    // AlertOnCallRule "P1 alerts" -> Right Away -> Payments + Retired policies when severity == Critical.
    sqlx::query(
        r#"INSERT INTO "AlertOnCallRule" ("_id", "projectId", "name", "isEnabled", "pageAs", "whenToPage", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'P1 alerts', true, 'Responders', 'Right Away', 1, 'System', now(), now())"#,
    )
    .bind(p1_rule_id)
    .bind(proj_uuid)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertOnCallRuleAlertSeverity" ("alertOnCallRuleId", "alertSeverityId")
           VALUES ($1, $2)"#,
    )
    .bind(p1_rule_id)
    .bind(sev_p1)
    .execute(&w.pool)
    .await?;
    for pid in [policy_uuid, archived_policy] {
        sqlx::query(
            r#"INSERT INTO "AlertOnCallRuleOnCallDutyPolicy" ("alertOnCallRuleId", "onCallDutyPolicyId")
               VALUES ($1, $2)"#,
        )
        .bind(p1_rule_id)
        .bind(pid)
        .execute(&w.pool)
        .await?;
    }

    // Three waiting runs on the alert:
    //  - `working_hours_run`: held for working hours -> MUST start early with exact reason.
    //  - `on_call_hours_run`: waiting for a schedule's on-call hours -> MUST stay Waiting.
    //  - `archived_run`: archived policy -> MUST stay Waiting for the worker to end.
    let working_hours_run = Uuid::new_v4();
    let on_call_hours_run = Uuid::new_v4();
    let archived_run = Uuid::new_v4();
    let future_start = Utc::now() + Duration::hours(6);
    for (run_id, pid, msg) in [
        (
            working_hours_run,
            policy_uuid,
            "Waiting for working hours. Paging starts Mon 09:00 (UTC).",
        ),
        (
            on_call_hours_run,
            policy_uuid,
            "Waiting for on-call hours. Paging starts Mon 08:00 (Europe/Copenhagen).",
        ),
        (
            archived_run,
            archived_policy,
            "Waiting for working hours. Paging starts Mon 09:00 (UTC).",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", "projectId", "onCallDutyPolicyId", "triggeredByAlertId",
                   "status", "statusMessage", "userNotificationEventType",
                   "pagingStartsAt", "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, 'Waiting', $5, 'Alert Created', $6, 1, 'System', now(), now())"#,
        )
        .bind(run_id)
        .bind(proj_uuid)
        .bind(pid)
        .bind(alert_id)
        .bind(msg)
        .bind(future_start)
        .execute(&w.pool)
        .await?;
    }

    // Upgrade the alert's severity to Critical via `PgService` (exact production hook path!).
    let alert_table = find_table("Alert").ok_or("Alert table missing")?;
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(alert_id.to_string()));
    let mut data = Map::new();
    data.insert("alertSeverityId".to_string(), json!(sev_p1.to_string()));
    w.service
        .update_by(
            alert_table,
            UpdateBy::new(query, data, InteractionProps::root()),
        )
        .await?;

    let (wh_status, wh_reason): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "pagingStartedEarlyReason"
           FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
    )
    .bind(working_hours_run)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(wh_status, "Scheduled");
    assert_eq!(
        wh_reason.as_deref(),
        Some(r#"The alert now matches on-call rule "P1 alerts", which pages right away."#)
    );

    // Protected waiting runs stayed Waiting.
    for protected in [on_call_hours_run, archived_run] {
        let status: String = sqlx::query_scalar(
            r#"SELECT "status" FROM "OnCallDutyPolicyExecutionLog" WHERE "_id" = $1"#,
        )
        .bind(protected)
        .fetch_one(&w.pool)
        .await?;
        assert_eq!(status, "Waiting", "run {protected} should remain Waiting");
    }

    // Alert feed immediately shows the exact Node "started paging early" entry once.
    let expected_early = (
        format!(
            "On-call policy **{}** started paging early. The alert now matches on-call rule \"P1 alerts\", which pages right away.",
            policy_link()
        ),
        YELLOW.to_string(),
    );
    assert_eq!(w.alert_feed(alert_id).await?, vec![expected_early.clone()]);

    // Worker tick promotes and pages Level 1 WITHOUT duplicating the early-start entry.
    w.tick_runs(Utc::now() + Duration::seconds(5)).await?;
    let feed_after = w.alert_feed(alert_id).await?;
    assert_eq!(
        feed_after.iter().filter(|e| **e == expected_early).count(),
        1,
        "worker tick must not duplicate the started-early entry: {feed_after:?}"
    );
    Ok(())
}

#[tokio::test]
async fn page_again_writes_nodes_paged_again_entry_including_last() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let proj_uuid = Uuid::parse_str(PROJ)?;
    let policy_uuid = Uuid::parse_str(POLICY)?;
    let inc_uuid = Uuid::parse_str(INC_1)?;
    let ada_uuid = Uuid::parse_str(ADA)?;

    // Configure 30-minute acknowledgement timeout on Payments policy.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicy"
           SET "acknowledgementTimeoutInMinutes" = 30
           WHERE "_id" = $1"#,
    )
    .bind(policy_uuid)
    .execute(&w.pool)
    .await?;

    // The incident is acknowledged, not resolved.
    let ack_state = Uuid::parse_str(INC_ACKNOWLEDGED)?;
    sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $1 WHERE "_id" = $2"#)
        .bind(ack_state)
        .bind(inc_uuid)
        .execute(&w.pool)
        .await?;

    // Run 1: acknowledged by Ada 31 minutes ago -> triggers page again (1 of 5).
    let now = Utc::now();
    let ack_at = now - Duration::minutes(31);
    let run_1 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "acknowledgedByUserId", "acknowledgedAt", "acknowledgementTimeoutStartedAt",
               "pageAgainNumber", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, 'Execution Completed',
                   'Execution completed because incident is acknowledged or resolved.',
                   'Incident Created', $5, $6, $6, 0, 1, 'System', $6, $6)"#,
    )
    .bind(run_1)
    .bind(proj_uuid)
    .bind(policy_uuid)
    .bind(inc_uuid)
    .bind(ada_uuid)
    .bind(ack_at)
    .execute(&w.pool)
    .await?;

    let run_messages = RunMessageConfig::default();
    let report = page_again_after_ack_timeout(
        PageAgainDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert_eq!(report.paged_again, 1, "{report:?}");

    let expected_first = (
        format!(
            "On-call policy **{}** is paging again (1 of 5): the incident is still not resolved 30 minutes after **{}** acknowledged it.",
            policy_link(),
            person("Ada Lovelace", ADA)
        ),
        YELLOW.to_string(),
    );
    let feed = w.feed().await?;
    assert!(
        feed.contains(&expected_first),
        "expected Node's page-again (1 of 5) feed entry, got: {feed:?}"
    );

    // Mark the 1st page-again run completed and add 3 more completed page-again runs (so 4 prior
    // page-again runs exist and none are actively paging), then arm the 4th run's clock so the
    // next tick fires the 5th and last page again `(5 of 5 — last)`.
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Execution Completed'
           WHERE "triggeredByIncidentId" = $1
             AND "status" IN ('Scheduled', 'Started', 'Executing')"#,
    )
    .bind(inc_uuid)
    .execute(&w.pool)
    .await?;
    for num in [2_i32, 3, 4] {
        let prev_run = Uuid::new_v4();
        let clock_col = if num == 4 { Some(ack_at) } else { None };
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
                   "status", "statusMessage", "userNotificationEventType",
                   "acknowledgedByUserId", "acknowledgedAt", "acknowledgementTimeoutStartedAt",
                   "pageAgainNumber", "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, 'Execution Completed',
                       'Execution completed because incident is acknowledged or resolved.',
                       'Incident Created', $5, $6, $7, $8, 1, 'System', $6, $6)"#,
        )
        .bind(prev_run)
        .bind(proj_uuid)
        .bind(policy_uuid)
        .bind(inc_uuid)
        .bind(ada_uuid)
        .bind(ack_at)
        .bind(clock_col)
        .bind(num)
        .execute(&w.pool)
        .await?;
    }

    let report_5 = page_again_after_ack_timeout(
        PageAgainDeps {
            pool: &w.pool,
            cache: w.cache.as_ref(),
            oncall_store: Arc::clone(&w.store),
            dispatcher: Arc::clone(&w.dispatcher),
            run_message_config: &run_messages,
        },
        now,
        &|| false,
    )
    .await?;
    on_their_way::finish().await;
    assert_eq!(report_5.paged_again, 1, "{report_5:?}");

    let expected_last = (
        format!(
            "On-call policy **{}** is paging again (5 of 5, the last time): the incident is still not resolved 30 minutes after **{}** acknowledged it.",
            policy_link(),
            person("Ada Lovelace", ADA)
        ),
        YELLOW.to_string(),
    );
    let feed_5 = w.feed().await?;
    assert!(
        feed_5.contains(&expected_last),
        "expected Node's page-again (5 of 5 — last) feed entry, got: {feed_5:?}"
    );
    Ok(())
}

#[tokio::test]
async fn failed_initial_feed_entry_is_recovered_by_worker_ending_and_escalation() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let relay = w.run_feed_relay();
    let proj_uuid = Uuid::parse_str(PROJ)?;
    let policy_uuid = Uuid::parse_str(POLICY)?;
    let inc_uuid = Uuid::parse_str(INC_1)?;
    let started_entry = (
        format!("On-call policy **{}** started paging.", policy_link()),
        YELLOW.to_string(),
    );

    // Helper trigger to make `IncidentFeed` inserts fail transiently.
    let install_fail_trigger = |pool: PgPool| async move {
        sqlx::raw_sql(
            r#"CREATE OR REPLACE FUNCTION fail_incident_feed_insert() RETURNS trigger AS $$
               BEGIN RAISE EXCEPTION 'transient incident feed failure'; END $$ LANGUAGE plpgsql;
               CREATE TRIGGER fail_incident_feed_insert BEFORE INSERT ON "IncidentFeed"
               FOR EACH ROW EXECUTE FUNCTION fail_incident_feed_insert();"#,
        )
        .execute(&pool)
        .await
    };
    let drop_fail_trigger = |pool: PgPool| async move {
        sqlx::raw_sql(
            r#"DROP TRIGGER IF EXISTS fail_incident_feed_insert ON "IncidentFeed";
               DROP FUNCTION IF EXISTS fail_incident_feed_insert();"#,
        )
        .execute(&pool)
        .await
    };

    // Case A: Initial feed write fails on creation -> remembered in `OnCallRunStartedFeedPending`
    // -> worker tick recovers the entry once and clears the pending marker.
    let run_a = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "lastExecutedEscalationRuleId", "lastExecutedEscalationRuleOrder",
               "lastEscalationRuleExecutedAt", "executeNextEscalationRuleInMinutes",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, 'Executing', 'Execution started...',
                   'Incident Created', $5, 1, $6, 30, 1, 'System', $6, $6)"#,
    )
    .bind(run_a)
    .bind(proj_uuid)
    .bind(policy_uuid)
    .bind(inc_uuid)
    .bind(Uuid::parse_str(RULE_1)?)
    .bind(now)
    .execute(&w.pool)
    .await?;

    install_fail_trigger(w.pool.clone()).await?;
    relay.tell_run(run_a, OnCallRunFeedNews::Created).await;
    drop_fail_trigger(w.pool.clone()).await?;

    assert!(w.feed().await?.is_empty(), "feed insert should have failed");
    let pending = read_started_feed_pending(w.cache.as_ref(), &run_a.to_string()).await;
    assert_eq!(
        pending.as_ref().map(|p| (p.kind, p.failed_tries)),
        Some((StartedFeedKind::Started, 1)),
        "failed start feed entry must be remembered in OnCallRunStartedFeedPending: {pending:?}"
    );

    // Worker tick recovers the missing start entry and clears the cache marker.
    w.tick_runs(now + Duration::minutes(1)).await?;
    assert_eq!(w.feed().await?, vec![started_entry.clone()]);
    assert!(
        read_started_feed_pending(w.cache.as_ref(), &run_a.to_string())
            .await
            .is_none(),
        "pending marker must be forgotten once recovered"
    );
    // A second worker tick does not duplicate it.
    w.tick_runs(now + Duration::minutes(2)).await?;
    assert_eq!(w.feed().await?, vec![started_entry.clone()]);

    // Case B: Run ends BEFORE the next worker tick -> `tell_status` recovers the pending start
    // entry FIRST, then writes the stopped entry so the feed stays in chronological order.
    sqlx::query(r#"DELETE FROM "IncidentFeed""#)
        .execute(&w.pool)
        .await?;
    let run_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, 'Scheduled', 'Scheduled.',
                   'Incident Created', 1, 'System', $5, $5)"#,
    )
    .bind(run_b)
    .bind(proj_uuid)
    .bind(policy_uuid)
    .bind(inc_uuid)
    .bind(now)
    .execute(&w.pool)
    .await?;

    install_fail_trigger(w.pool.clone()).await?;
    relay.tell_run(run_b, OnCallRunFeedNews::Created).await;
    drop_fail_trigger(w.pool.clone()).await?;
    assert!(
        read_started_feed_pending(w.cache.as_ref(), &run_b.to_string())
            .await
            .is_some()
    );

    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Execution Completed',
               "statusMessage" = 'Execution completed because incident is acknowledged or resolved.'
           WHERE "_id" = $1"#,
    )
    .bind(run_b)
    .execute(&w.pool)
    .await?;
    relay
        .tell_run(run_b, OnCallRunFeedNews::StatusWritten)
        .await;

    let stopped_handled = (
        format!(
            "On-call policy **{}** stopped paging because the incident is acknowledged or resolved.",
            policy_link()
        ),
        GREEN.to_string(),
    );
    assert_eq!(
        w.feed().await?,
        vec![started_entry.clone(), stopped_handled],
        "ending a run with a pending start entry must write start before stopped"
    );
    assert!(
        read_started_feed_pending(w.cache.as_ref(), &run_b.to_string())
            .await
            .is_none()
    );

    // Case C: `recover_started_feed_entry_for_escalation` on a handed-over `Scheduled` run
    // with NO cache marker: worker ensures the start entry is written BEFORE Level 1 pages Ada.
    sqlx::query(r#"DELETE FROM "IncidentFeed""#)
        .execute(&w.pool)
        .await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Execution Completed'
           WHERE "_id" = $1"#,
    )
    .bind(run_a)
    .execute(&w.pool)
    .await?;
    let run_c = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "triggeredByIncidentId",
               "status", "statusMessage", "userNotificationEventType",
               "pagingStartsAt", "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, 'Scheduled', 'Scheduled.',
                   'Incident Created', $5, 1, 'System', $5, $5)"#,
    )
    .bind(run_c)
    .bind(proj_uuid)
    .bind(policy_uuid)
    .bind(inc_uuid)
    .bind(now)
    .execute(&w.pool)
    .await?;

    w.tick_runs(now + Duration::minutes(3)).await?;
    let feed_c = w.feed().await?;
    assert_eq!(
        feed_c.len(),
        2,
        "expected [started paging, paging Ada]: {feed_c:?}"
    );
    assert_eq!(feed_c[0], started_entry);
    assert_eq!(
        feed_c[1],
        (
            format!(
                "On-call policy **{}** is paging **{}** via email at **Level 1 of 2**.",
                policy_link(),
                person("Ada Lovelace", ADA)
            ),
            GREEN.to_string()
        )
    );
    Ok(())
}

#[derive(Debug, Default)]
struct RecordingOnCallMessaging {
    posted: parking_lot::Mutex<Vec<WorkspaceMessage>>,
    refreshed_runs: parking_lot::Mutex<Vec<String>>,
    /// Whether no message can be drawn now, and the runs left to a job.
    does_not_answer: parking_lot::Mutex<bool>,
    runs_left_to_a_job: parking_lot::Mutex<Vec<String>>,
}

#[async_trait]
impl WorkspaceMessaging for RecordingOnCallMessaging {
    async fn connected_workspaces(&self, _project_id: &str) -> Vec<WorkspaceType> {
        Vec::new()
    }

    async fn account_in_workspace(
        &self,
        _project_id: &str,
        _user_id: &str,
        _workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        None
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}
    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}
    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}
    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    async fn draw_on_call_run(
        &self,
        _project_id: &str,
        run_id: &str,
        _reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        self.refreshed_runs.lock().push(run_id.to_string());
        if *self.does_not_answer.lock() {
            return Err("the database does not answer".to_string());
        }
        Ok(())
    }

    async fn draw_on_call_run_later(&self, run_id: &str) {
        self.runs_left_to_a_job.lock().push(run_id.to_string());
    }

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}
}

/// On-call policy run hooks and `PagingFeed` write their `IncidentFeed` rows via `RecordFeeds`
/// (feed-only, avoiding per-step channel spam) AND refresh the single live workspace run message
/// (`WorkspaceMessaging::draw_on_call_run`) across creation, status updates
/// (including non-feed-news transitions like `Executing`), and step writes.
#[tokio::test]
async fn on_call_run_hooks_and_paging_feed_refresh_workspace_run_message_without_spam() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Payments', 'payments')"#,
    )
    .bind(Uuid::parse_str(POLICY)?)
    .bind(Uuid::parse_str(PROJ)?)
    .execute(&pool)
    .await?;
    let dashboard = DashboardUrl::new(true, HOST);
    let messaging = Arc::new(RecordingOnCallMessaging::default());
    let relay = WorkspaceMessagingRelay::default();
    relay.fill(Arc::clone(&messaging) as Arc<dyn WorkspaceMessaging>);

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(dashboard.clone())
            .with_workspace_messaging(relay),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let feed = PagingFeed::new(pool.clone(), Arc::clone(&service), dashboard)
        .with_workspace_messaging(Arc::clone(&messaging) as Arc<dyn WorkspaceMessaging>);

    // 1. Creating a run through `PgService` writes the "started paging" feed row AND refreshes
    //    the run's live workspace message.
    let run_table = find_table("OnCallDutyPolicyExecutionLog").ok_or("run table")?;
    let created = service
        .create(
            run_table,
            serde_json::json!({
                "projectId": PROJ,
                "onCallDutyPolicyId": POLICY,
                "triggeredByIncidentId": INC_1,
                "userNotificationEventType": "Incident Created",
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let run_id_str = created
        .record
        .get("_id")
        .and_then(serde_json::Value::as_str)
        .ok_or("run id")?
        .to_string();
    let run_id = Uuid::parse_str(&run_id_str)?;

    on_their_way::finish().await;
    assert_eq!(
        messaging.refreshed_runs.lock().as_slice(),
        std::slice::from_ref(&run_id_str),
        "onCreateSuccess must trigger live workspace run message refresh"
    );
    assert!(
        messaging.posted.lock().is_empty(),
        "run feed entry is feed-only; workspace receives the live run message, not raw step spam"
    );

    // 2. Updating status to `Executing` (non-feed-news) still refreshes the live workspace message.
    messaging.refreshed_runs.lock().clear();
    service
        .update_one_by_id(
            run_table,
            run_id,
            serde_json::json!({ "status": "Executing" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            None,
            &InteractionProps::root(),
        )
        .await?;
    on_their_way::finish().await;
    assert_eq!(
        messaging.refreshed_runs.lock().as_slice(),
        std::slice::from_ref(&run_id_str),
        "non-feed-news status transitions must still refresh live workspace run message"
    );

    // 3. Updating status to `Execution Completed` writes the end feed row AND refreshes again.
    messaging.refreshed_runs.lock().clear();
    service
        .update_one_by_id(
            run_table,
            run_id,
            serde_json::json!({
                "status": "Execution Completed",
                "statusMessage": "Execution completed because incident is acknowledged or resolved."
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
            None,
            &InteractionProps::root(),
        )
        .await?;
    on_their_way::finish().await;
    assert_eq!(
        messaging.refreshed_runs.lock().as_slice(),
        std::slice::from_ref(&run_id_str)
    );

    // 4. Direct `PagingFeed::tell_run` (e.g. from phone keypad / worker / AI hold release) also
    //    refreshes the live workspace message.
    messaging.refreshed_runs.lock().clear();
    feed.tell_run(
        run_id,
        ou_domain_incidents::paging_feed::RunFeedNews::PagedAgain {
            page_again_number: 1,
            minutes: 15,
            acknowledged_by_user_id: None,
        },
    )
    .await;
    on_their_way::finish().await;
    assert_eq!(
        messaging.refreshed_runs.lock().as_slice(),
        std::slice::from_ref(&run_id_str)
    );

    // 5. A message that cannot be drawn is left to a job (#18848).
    assert!(messaging.runs_left_to_a_job.lock().is_empty());
    *messaging.does_not_answer.lock() = true;
    let config = ou_domain_incidents::policy_runs::run_message::RunMessageConfig {
        messaging: Some(Arc::clone(&messaging) as Arc<dyn WorkspaceMessaging>),
        ..Default::default()
    };
    ou_domain_incidents::policy_runs::RunMessageRefresher::new(pool.clone(), config)
        .refresh(run_id);
    on_their_way::finish().await;
    assert_eq!(*messaging.runs_left_to_a_job.lock(), [run_id_str]);

    let feed_rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'OnCallPolicy'
           ORDER BY "createdAt", "_id""#,
    )
    .bind(Uuid::parse_str(INC_1)?)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        feed_rows.len(),
        3,
        "expected started + completed + paged-again rows: {feed_rows:?}"
    );
    assert!(messaging.posted.lock().is_empty());
    Ok(())
}

// ------------------------------------------- the message that follows a run in the chats

/// What a fake Slack was asked: the methods of its API, each with what it was sent.
type SlackCalls = Arc<Mutex<Vec<(String, Value)>>>;

/// Answers as Slack does for a workspace whose one channel is `ops`.
async fn slack(State(calls): State<SlackCalls>, uri: Uri, body: Bytes) -> Json<Value> {
    let method = uri.path().trim_start_matches("/api/").to_string();
    let mut calls = calls.lock();
    calls.push((
        method.clone(),
        serde_json::from_slice(&body).unwrap_or_default(),
    ));
    Json(match method.as_str() {
        "conversations.list" => {
            json!({ "ok": true, "channels": [{ "id": "C_OPS", "name": "ops" }] })
        }
        "chat.postMessage" => {
            json!({ "ok": true, "channel": "C_OPS", "ts": format!("{}.1", calls.len()) })
        }
        _ => json!({ "ok": true }),
    })
}

/// What was sent to `method` since the last look, in order.
fn take(calls: &SlackCalls, method: &str) -> Vec<Value> {
    let mut calls = calls.lock();
    let (taken, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *calls)
        .into_iter()
        .partition(|(asked, _)| asked == method);
    *calls = rest;
    taken.into_iter().map(|(_, body)| body).collect()
}

/// A Slack message's words, with every moment in them as `TIME`.
fn words(message: &Value) -> String {
    let mut words = String::new();
    for block in message["blocks"].as_array().into_iter().flatten() {
        words.push_str(block["text"]["text"].as_str().unwrap_or_default());
    }
    while let Some(start) = words.find("<!date^") {
        let end = words[start..]
            .find('>')
            .map_or(words.len(), |end| start + end + 1);
        words.replace_range(start..end, "TIME");
    }
    words
}

impl World {
    /// Connects the project to a fake Slack, whose channel `ops` is told of its incidents, each
    /// in a thread of its own.
    async fn connect_slack(&self) -> Result<SlackCalls, Box<dyn std::error::Error>> {
        let calls = SlackCalls::default();
        let app = Router::new().fallback(slack).with_state(Arc::clone(&calls));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let api = format!("http://{}/api", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let connection = json!({
            "projectId": PROJ, "workspaceType": "Slack", "authToken": "xoxb",
            "workspaceProjectId": "T_ACME", "miscData": { "botUserId": "U_BOT" },
        });
        self.service
            .create(
                find_table("WorkspaceProjectAuthToken").ok_or("no such table")?,
                connection.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        sqlx::query(
            r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
                   "eventType", "workspaceType", "notificationRule")
               VALUES (gen_random_uuid(), 1, $1::uuid, 'Operations', 'Incident', 'Slack', $2)"#,
        )
        .bind(PROJ)
        .bind(json!({
            "shouldPostToExistingChannel": true, "existingChannelNames": "ops",
            "shouldPostUpdatesInThread": true, "shouldBroadcastKeyUpdatesInChannel": true,
        }))
        .execute(&self.pool)
        .await?;
        let engine = LiveWorkspaceMessaging::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            format!("https://{HOST}"),
        )
        .with_slack_client(SlackClient::new(api, false));
        self.workspaces
            .fill(Arc::new(engine) as Arc<dyn WorkspaceMessaging>);
        Ok(calls)
    }

    /// Posts what says that the incident was created: the message its thread hangs on.
    async fn announce_incident(&self) -> Option<String> {
        let record = WorkspaceRecord::new(PROJ, WorkspaceEventType::Incident, INC_1);
        let mut message = WorkspaceMessage::new(record, "Incident INC-1 created");
        message.announces_record = true;
        message.update_kinds = Some(vec![WorkspaceUpdateKind::Created]);
        let posted = self.workspaces.post_message(&message).await;
        posted.first().map(|posted| posted.message_id.clone())
    }
}

/// #17047: the incident's channel hears of its run in one message, in the incident's thread: the
/// policy and the incident with their links, the level and until when it waits, and who was
/// paged how. It is edited as the run goes on, and a new message says that nobody acknowledged.
#[tokio::test]
async fn a_run_is_told_level_by_level_until_nobody_is_left_to_page() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let slack = w.connect_slack().await?;
    let thread = w.announce_incident().await.ok_or("not announced")?;
    take(&slack, "chat.postMessage");
    let dashboard = format!("https://{HOST}/dashboard/{PROJ}");
    let policy = format!("*<{dashboard}/on-call-duty/policies/{POLICY}|Payments>*");
    let incident = format!("*<{dashboard}/incidents/{INC_1}|Incident INC-1>*");

    let run = w.start().await?;
    let every_step =
        format!("<{dashboard}/on-call-duty/execution-logs/{run}|See every step in OneUptime>");
    let posted = take(&slack, "chat.postMessage");
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert_eq!(posted[0]["channel"], "C_OPS");
    assert_eq!(posted[0]["thread_ts"], thread.as_str());
    assert_eq!(posted[0]["text"], "Payments is paging for Incident INC-1");
    // The pages that go out behind the message may have edited it already.
    let edited = take(&slack, "chat.update");
    assert_eq!(
        words(edited.last().unwrap_or(&posted[0])),
        format!(
            "📟 {policy} is paging for {incident}\n\n\
             *Level 1 of 2*: if nobody acknowledges by TIME, DBA leads (Level 2 of 2) is next.\n\n\
             • *Ada Lovelace*: paged once · by email\n\n{every_step}"
        )
    );

    // Nobody acknowledged for half an hour.
    let now = Utc::now();
    w.tick_runs(now + Duration::minutes(31)).await?;
    let edited = take(&slack, "chat.update");
    assert_eq!(
        words(edited.last().ok_or("not edited")?),
        format!(
            "📟 {policy} is paging for {incident}\n\n\
             *DBA leads (Level 2 of 2)*: if nobody acknowledges by TIME, paging stops.\n\n\
             • *Ada Lovelace*: paged once · by email\n\
             • *Grace Hopper*: paged once · by email\n\n{every_step}"
        )
    );
    assert_eq!(take(&slack, "chat.postMessage"), Vec::<Value>::new());

    // Nor for the next one: somebody has to take it, and whoever is in the channel reads so.
    for minutes in [62, 93] {
        w.tick_runs(now + Duration::minutes(minutes)).await?;
    }
    let edited = take(&slack, "chat.update");
    assert_eq!(
        words(edited.last().ok_or("not edited")?),
        format!(
            "⚠️ {policy} went through every escalation rule for {incident} and nobody \
             acknowledged\n\n\
             • *Ada Lovelace*: paged once · by email\n\
             • *Grace Hopper*: paged once · by email\n\n{every_step}"
        )
    );
    let alarms = take(&slack, "chat.postMessage");
    assert_eq!(alarms.len(), 1, "{alarms:?}");
    assert_eq!(alarms[0]["thread_ts"], thread.as_str());
    assert_eq!(alarms[0]["reply_broadcast"], true);
    assert_eq!(
        words(&alarms[0]),
        format!(
            "⚠️ Nobody has acknowledged {incident}. {policy} paged Ada Lovelace and Grace \
             Hopper, went through every escalation rule and has stopped paging. Someone needs to \
             take it."
        )
    );
    Ok(())
}

/// #17047: once somebody the run paged acknowledges, its message says who.
#[tokio::test]
async fn a_run_s_message_says_who_acknowledged() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let slack = w.connect_slack().await?;
    w.announce_incident().await.ok_or("not announced")?;
    // Ada's rules email her again after ten minutes, so her page stays open until she answers.
    w.email_again_after(ADA, 10).await?;
    w.start().await?;
    take(&slack, "chat.postMessage");
    take(&slack, "chat.update");

    let (status, body) = w
        .post_as_ada(
            &format!("/on-call-page/acknowledge/incident/{INC_1}"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let edited = take(&slack, "chat.update");
    let told = words(edited.last().ok_or("not edited")?);
    let dashboard = format!("https://{HOST}/dashboard/{PROJ}");
    assert!(
        told.starts_with(&format!(
            "✅ *Ada Lovelace* acknowledged *<{dashboard}/incidents/{INC_1}|Incident INC-1>*, so \
             *<{dashboard}/on-call-duty/policies/{POLICY}|Payments>* stopped paging\n\n\
             • *Ada Lovelace*: acknowledged · paged once · by email\n\n"
        )),
        "{told}"
    );
    Ok(())
}

/// #18067: nothing is said of a run whose first level has yet to begin, also when an older
/// version of the server wrote it at place 0. Its first message names the level.
#[tokio::test]
async fn a_run_is_told_of_once_its_first_level_has_begun() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let slack = w.connect_slack().await?;
    w.announce_incident().await.ok_or("not announced")?;
    take(&slack, "chat.postMessage");
    let run = w
        .engine
        .schedule_execution(page_about_the_incident())
        .await?;
    w.draw(&run.id).await?;
    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyExecutionLog" SET "lastExecutedEscalationRuleOrder" = 0"#,
    )
    .execute(&w.pool)
    .await?;
    w.draw(&run.id).await?;
    on_their_way::finish().await;
    assert_eq!(take(&slack, "chat.postMessage"), Vec::<Value>::new());

    w.tick_runs(Utc::now() + Duration::minutes(1)).await?;
    let posted = take(&slack, "chat.postMessage");
    assert_eq!(posted.len(), 1, "{posted:?}");
    let told = words(&posted[0]);
    let first = "*Level 1 of 2*: if nobody acknowledges by TIME, DBA leads (Level 2 of 2) is next.";
    assert!(told.contains(first), "{told}");
    Ok(())
}

/// #18067: a page to people by name is told of once it went through all of them, in one message
/// that says what came of it.
#[tokio::test]
async fn a_page_by_name_is_told_of_once_everybody_was_paged() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let slack = w.connect_slack().await?;
    w.announce_incident().await.ok_or("not announced")?;
    w.add_linus().await?;
    for (people, says) in [
        (
            users(&[ADA, GRACE]),
            "• *Ada Lovelace*: paged once · by email",
        ),
        (users(&[LINUS]), "could not reach anyone for"),
    ] {
        take(&slack, "chat.postMessage");
        w.page_directly(people).await?;
        let posted = take(&slack, "chat.postMessage");
        assert_eq!(posted.len(), 1, "{posted:?}");
        // The emails that go out behind the message may have edited it already.
        let edited = take(&slack, "chat.update");
        let told = words(edited.last().unwrap_or(&posted[0]));
        assert!(told.contains(says), "{told}");
    }
    Ok(())
}

/// #18067: a level that is deleted while a run is on it keeps its number and its name in the
/// run's message.
#[tokio::test]
async fn a_level_deleted_while_a_run_is_on_it_is_still_named() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let slack = w.connect_slack().await?;
    w.announce_incident().await.ok_or("not announced")?;
    let run = w.start().await?;
    w.tick_runs(Utc::now() + Duration::minutes(31)).await?;
    assert!(w.is_on(&run, RULE_2).await?);
    w.service
        .delete_one_by_id(
            find_table("OnCallDutyPolicyEscalationRule").ok_or("no such table")?,
            Uuid::parse_str(RULE_2)?,
            false,
            &InteractionProps::root(),
        )
        .await?;
    take(&slack, "chat.update");
    w.draw(&run).await?;
    let edited = take(&slack, "chat.update");
    let told = words(edited.last().ok_or("not edited")?);
    let named = "*Level 2: DBA leads (deleted)*: if nobody acknowledges by TIME, paging stops.";
    assert!(told.contains(named), "{told}");
    Ok(())
}

/// #21651 (1): when all of a responder's notification rules are delayed, firing the first
/// delayed rule must keep the execution log timeline step in `Notification Sent` (not revert it
/// to `Executing`) so every subsequent delayed notification appears in the incident feed.
#[tokio::test]
async fn delayed_only_rules_keep_notification_sent_and_record_later_feed_entries() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // Replace Ada's immediate (0-min) rule with three delayed rules across two channels:
    // 1m email, 2m SMS (distinct channel so `each_channel_is_news_once_a_page` posts "again via SMS"),
    // and 3m email (so the page stays Executing after Tick 1 and completes only on Tick 3).
    sqlx::query(
        r#"UPDATE "UserNotificationRule"
           SET "notifyAfterMinutes" = 1
           WHERE "userId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(ADA)
    .execute(&w.pool)
    .await?;
    let sms_id = Uuid::new_v4();
    sqlx::query(r#"UPDATE "Project" SET "enableSmsNotifications" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(PROJ)
        .execute(&w.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "UserSMS" ("_id", "projectId", "userId", "phone", "verificationCode",
               "isVerified", "version")
           VALUES ($1, $2::uuid, $3::uuid, '+14155550100', '123456', TRUE, 1)"#,
    )
    .bind(sms_id)
    .bind(PROJ)
    .bind(ADA)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId", "ruleType",
               "incidentSeverityId", "userSmsId", "notifyAfterMinutes", "isOptOut", "version",
               "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), $1::uuid, $2::uuid,
               'When incident on-call policy is executed', $3::uuid, $4, 2, FALSE, 1, NOW(), NOW())"#,
    )
    .bind(PROJ)
    .bind(ADA)
    .bind(INC_SEV)
    .bind(sms_id)
    .execute(&w.pool)
    .await?;
    w.email_again_after(ADA, 3).await?;

    let run = w.start().await?;
    let started_at: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "createdAt" FROM "UserOnCallLog"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "userId" = $2::uuid
           LIMIT 1"#,
    )
    .bind(&run)
    .bind(ADA)
    .fetch_one(&w.pool)
    .await?;

    // Before the first delayed rule is due, the timeline step is already Notification Sent.
    let lines_initial = w.lines(&run).await?;
    assert_eq!(lines_initial.len(), 1);
    assert_eq!(lines_initial[0].1, "Notification Sent");

    // Tick 1 (after 1 min): first delayed rule fires; 2m and 3m rules remain pending.
    w.tick_pages(started_at + Duration::seconds(90)).await?;
    on_their_way::finish().await;
    let lines_after_first = w.lines(&run).await?;
    assert_eq!(
        lines_after_first[0].1, "Notification Sent",
        "timeline step must not revert to Executing after first delayed rule: {lines_after_first:?}"
    );
    let page_msg: String = sqlx::query_scalar(
        r#"SELECT "statusMessage" FROM "UserOnCallLog"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "userId" = $2::uuid
           LIMIT 1"#,
    )
    .bind(&run)
    .bind(ADA)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(page_msg, "Alert Sent");

    // Tick 2 (after 2 min): second delayed rule (SMS) fires and MUST appear in the incident feed.
    w.tick_pages(started_at + Duration::seconds(150)).await?;
    on_their_way::finish().await;
    let lines_after_second = w.lines(&run).await?;
    assert_eq!(lines_after_second[0].1, "Notification Sent");
    let feed_after_second = w.feed().await?;
    assert!(
        feed_after_second
            .iter()
            .any(|(md, _)| md.contains("again via SMS")),
        "second delayed rule was dropped from incident feed: {feed_after_second:?}"
    );

    // Tick 3 (after 3 min): final email rule completes the page without duplicating the initial entry.
    w.tick_pages(started_at + Duration::seconds(210)).await?;
    on_their_way::finish().await;
    assert_eq!(w.transports.sent.lock().len(), 2);
    let final_feed = w.feed().await?;
    let no_channel_initial = final_feed
        .iter()
        .filter(|(md, _)| md.contains("is paging") && !md.contains(" via "))
        .count();
    assert_eq!(
        no_channel_initial, 1,
        "initial paging entry must not be written twice on completion: {final_feed:?}"
    );
    Ok(())
}

/// #21651 (2): when a schedule hands an absent responder's turn to the next person in rotation
/// via a skip override (no named substitute), the run's timeline step records `overridedByUserId`
/// and the incident feed explains whom they are covering for.
#[tokio::test]
async fn schedule_skip_override_stand_in_records_covering_for_user_and_feed_text() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let now = Utc::now();
    let sched_id = Uuid::new_v4().to_string();
    let layer = StoredScheduleLayer {
        id: Uuid::new_v4().to_string(),
        name: "Primary".to_string(),
        order: 1,
        config: LayerConfig {
            start_date_time_of_layer: now - Duration::days(3),
            hand_off_time: now - Duration::hours(1),
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        holiday_calendar_id: None,
        layer_users: vec![
            StoredScheduleLayerUser {
                id: Uuid::new_v4().to_string(),
                user_id: ADA.to_string(),
                order: 1,
            },
            StoredScheduleLayerUser {
                id: Uuid::new_v4().to_string(),
                user_id: GRACE.to_string(),
                order: 2,
            },
        ],
    };
    let schedule = OnCallScheduleRecord {
        id: sched_id.clone(),
        project_id: PROJ.to_string(),
        name: "Primary Rota".to_string(),
        timezone: Some("UTC".to_string()),
        covers_only_active_hours: false,
        roster_off_hours_until: None,
        current_user_id_on_roster: None,
        next_user_id_on_roster: None,
        shift_config_version: 0,
        owner_team_ids: Vec::new(),
        owner_user_ids: Vec::new(),
        label_ids: Vec::new(),
        layers: vec![layer],
    };
    w.store.upsert_schedule(schedule.clone()).await?;

    let inputs =
        ou_domain_incidents::escalation::schedule_layer_inputs(w.store.as_ref(), &schedule).await?;
    let current =
        ScheduleResolution::current_on_call(&inputs, &[], OverrideContext::default(), now)
            .ok_or("expected an on-call user in schedule")?;
    let (away_user, away_name, stand_in) = if current.user_id.eq_ignore_ascii_case(ADA) {
        (ADA, "Ada Lovelace", GRACE)
    } else {
        (GRACE, "Grace Hopper", ADA)
    };

    // Project-wide skip override (no named cover) for the person currently on call.
    w.store
        .upsert_override(StoredUserOverride {
            id: Uuid::new_v4().to_string(),
            project_id: PROJ.to_string(),
            record: UserOverrideRecord {
                override_user_id: away_user.to_string(),
                route_alerts_to_user_id: None,
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: None,
                starts_at: now - Duration::hours(1),
                ends_at: now + Duration::hours(4),
                cover_is_no_member: false,
            },
        })
        .await?;

    w.store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: RULE_1.to_string(),
            project_id: PROJ.to_string(),
            on_call_duty_policy_id: POLICY.to_string(),
            name: "Schedule Level".to_string(),
            order: 1,
            escalate_after_in_minutes: 30,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: vec![sched_id],
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await?;

    let run = w.start().await?;
    let row: (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "alertSentToUserId", "overridedByUserId"
           FROM "OnCallDutyPolicyExecutionLogTimeline"
           WHERE "onCallDutyPolicyExecutionLogId" = $1::uuid AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(&run)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(row.0, Some(Uuid::parse_str(stand_in)?));
    assert_eq!(
        row.1,
        Some(Uuid::parse_str(away_user)?),
        "skip-override stand-in must record overridedByUserId"
    );

    let feed = w.feed().await?;
    assert!(
        feed.iter()
            .any(|(md, _)| md.contains("covering for") && md.contains(away_name)),
        "expected covering-for sentence in incident feed, got {feed:?}"
    );
    Ok(())
}
