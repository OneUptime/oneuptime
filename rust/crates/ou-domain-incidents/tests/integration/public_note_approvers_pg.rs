//! Who is asked to approve a public note, over Node's tables: when it is sent, when a step
//! approves it, and - since who approves can change while it waits - when the project's approval
//! steps or the members of their teams change. The notes and steps are written through the
//! service every write of the Dashboard and the API runs through, and decided on through their
//! routes; what is looked at is what people receive: their emails, and the messages a fake that
//! answers as Slack does is sent.
//!
//! People are asked in the background, by the server's jobs, which run on threads of their own here
//! (`multi_thread`): a test may end while they do. On a single thread, the work stands still while
//! the test's database is dropped, and a connection it was just opening holds that up for the
//! minute PostgreSQL gives a sign-in - and with it whatever other tests create or drop on the same
//! server.

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{Request, StatusCode, Uri};
use axum::{Json, Router};
use http_body_util::BodyExt;
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::service::RecordingWorkflowEmitter;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::WorkspaceMessagingRelay;
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, SystemClock, UnconfiguredAiDraftProvider,
    UnconfiguredTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::public_note_approval::{
    read_public_note_approval_value, PublicNoteApprovalValue,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::testing::run_owed_notices;
use ou_workers::user_notifications::{ChannelDispatcher, UserNotificationService};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::Semaphore as Gate;
use tokio::task::JoinHandle;
use tower::ServiceExt;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) const SECRET: &str = "public-note-approvers-secret";
pub(crate) const HOST: &str = "oneuptime.example.com";
/// `NotificationSettingEventType.SEND_PUBLIC_NOTE_APPROVAL_REQUESTED_NOTIFICATION`.
const REQUESTED: &str = "Send notification when a public note is waiting for my approval";

pub(crate) const PROJ: Uuid = Uuid::from_u128(0x11111111_1111_4111_8111_111111111111);
/// Writes the notes.
pub(crate) const ANA: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222221);
/// Approve them.
pub(crate) const BOB: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222222);
pub(crate) const CY: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222223);
pub(crate) const DEE: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222224);
/// A member of the project who may not read its public notes.
pub(crate) const EVE: Uuid = Uuid::from_u128(0x22222222_2222_4222_8222_222222222225);
const PEOPLE: [(&str, Uuid); 5] = [
    ("ana", ANA),
    ("bob", BOB),
    ("cy", CY),
    ("dee", DEE),
    ("eve", EVE),
];
/// Everybody but Eve; it may do what a member of the project may.
const STAFF: Uuid = Uuid::from_u128(0x33333333_3333_4333_8333_333333333331);
pub(crate) const LEGAL: Uuid = Uuid::from_u128(0x33333333_3333_4333_8333_333333333332);
/// Eve's: it may read monitors.
const GUESTS: Uuid = Uuid::from_u128(0x33333333_3333_4333_8333_333333333333);
pub(crate) const INCIDENT: Uuid = Uuid::from_u128(0x44444444_4444_4444_8444_444444444441);

// ------------------------------------------------------------ what people get

#[derive(Debug)]
struct Mailbox {
    sent: Mutex<Vec<EmailMessage>>,
    /// Closed, no email gets through.
    gate: Gate,
    /// Whose emails are refused.
    refused: Mutex<Vec<&'static str>>,
    /// Whom an email was refused to.
    turned_away: Mutex<Vec<String>>,
}

impl Default for Mailbox {
    fn default() -> Self {
        Self {
            sent: Mutex::default(),
            gate: Gate::new(1),
            refused: Mutex::default(),
            turned_away: Mutex::default(),
        }
    }
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        // Only ever waited for: a gate is never closed for good.
        let _through = self.0.gate.acquire().await;
        let is_to = |name: &&str| message.to == format!("{name}@acme.test");
        if self.0.refused.lock().iter().any(is_to) {
            self.0.turned_away.lock().push(message.to.clone());
            return Err(EmailError::Transport("no such mailbox".to_string()));
        }
        self.0.sent.lock().push(message.clone());
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(ToMailbox(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(ToMailbox(Arc::clone(&self.0)))
    }
}

/// What a chat's server was sent: what was called there, and the body.
pub(crate) type ChatCalls = Arc<Mutex<Vec<(String, Value)>>>;

/// Answers as Slack's Web API does: a message to a person lands in the direct messages with
/// them.
async fn as_slack(State(calls): State<ChatCalls>, uri: Uri, body: Bytes) -> Json<Value> {
    let body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(&body)
                .map(|(key, value)| (key.to_string(), json!(value)))
                .collect(),
        )
    });
    let method = uri.path().trim_start_matches("/api/").to_string();
    let mut calls = calls.lock();
    calls.push((method, body.clone()));
    let to = body["channel"].as_str().unwrap_or_default();
    Json(json!({ "ok": true, "channel": format!("D-{to}"), "ts": format!("{}.1", calls.len()) }))
}

/// The direct messages with an approver in Mattermost, whose ids are 26 characters long.
pub(crate) const MATTERMOST_DM: &str = "directmessages000000000001";

/// Answers as a Mattermost server does. A post is kept with the id it got.
async fn as_mattermost(
    State(calls): State<ChatCalls>,
    uri: Uri,
    Json(mut body): Json<Value>,
) -> Json<Value> {
    let called = uri.path().trim_start_matches("/api/v4/").to_string();
    let mut calls = calls.lock();
    let id = match called.as_str() {
        "channels/direct" => MATTERMOST_DM.to_string(),
        _ => format!("post{:022}", calls.len()),
    };
    if called == "posts" {
        body["id"] = json!(id);
    }
    calls.push((called, body));
    Json(json!({ "id": id }))
}

/// Serves `chat`, and says where.
async fn served(chat: Router) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, chat).await;
    });
    Ok(address)
}

// ------------------------------------------------------------------ the world

/// The service the Dashboard and the API write through, over `pool`.
fn service_over(
    pool: &PgPool,
    relay: &ScheduleChangeTellerRelay,
    channels: &Arc<RecordedChannels>,
    workflows: &Arc<RecordingWorkflowEmitter>,
) -> TestResult<Arc<PgService>> {
    let workspaces = WorkspaceMessagingRelay::new();
    assert!(workspaces.fill(Arc::clone(channels) as _));
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default()
            .with_postgres(pool.clone())
            .with_dashboard_url(DashboardUrl::new(true, HOST)),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_encryption_secret(SECRET)
            .with_dashboard_url(DashboardUrl::new(true, HOST))
            .with_workspace_messaging(workspaces)
            .with_schedule_change_teller(relay.clone()),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            workflow_emitter: Some(Arc::clone(workflows) as _),
            ..PgServiceConfig::default()
        },
    )))
}

fn teller_over(
    pool: &PgPool,
    service: &Arc<PgService>,
    channels: &Arc<RecordedChannels>,
    dispatcher: ChannelDispatcher,
) -> ScheduleChangeTeller {
    ScheduleChangeTeller::new(
        pool.clone(),
        UserNotificationService::new(dispatcher),
        Semaphore::in_process(),
        PolicyChannels {
            service: Arc::clone(service),
            workspaces: Arc::clone(channels) as _,
            dashboard_url: DashboardUrl::new(true, HOST),
        },
    )
}

/// What takes the approval of public notes over `pool`, for tests that look at what is decided
/// and not at whom it tells.
pub(crate) fn approvals_over(
    pool: &PgPool,
) -> TestResult<(Arc<PgService>, Arc<ScheduleChangeTeller>)> {
    let relay = ScheduleChangeTellerRelay::default();
    let channels = Arc::new(RecordedChannels::default());
    let service = service_over(pool, &relay, &channels, &Arc::default())?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(1_000)),
    );
    let dispatcher = ChannelDispatcher::from_executor_deps(&deps);
    let teller = Arc::new(teller_over(pool, &service, &channels, dispatcher));
    assert!(relay.fill(Arc::clone(&teller)));
    Ok((service, teller))
}

/// The server's jobs, which run as they come, until this is dropped.
struct Worker(JoinHandle<()>);

impl Drop for Worker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct World {
    /// Gone before the database it works on.
    worker: Mutex<Option<Worker>>,
    /// The jobs that ask the approvers of a note and tell whoever sent it.
    jobs: Arc<DomainExecutorRegistry>,
    _db: TestPgDatabase,
    pub(crate) pool: PgPool,
    pub(crate) service: Arc<PgService>,
    relay: ScheduleChangeTellerRelay,
    pub(crate) teller: Arc<ScheduleChangeTeller>,
    mailbox: Arc<Mailbox>,
    pub(crate) slack: ChatCalls,
    mattermost: ChatCalls,
    mattermost_url: String,
    /// What the channels of incidents, episodes and maintenance events were posted.
    pub(crate) channels: Arc<RecordedChannels>,
    pub(crate) workflows: Arc<RecordingWorkflowEmitter>,
    app: Router,
    auth: Arc<InMemoryAuthResolver>,
}

impl World {
    /// The project asks for its public notes to be approved, and tells its people.
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        let world = Self::not_telling().await?;
        if let Some(world) = &world {
            world.start_telling();
        }
        Ok(world)
    }

    /// Hands the hooks what tells people, and has the server's jobs run.
    fn start_telling(&self) {
        assert!(self.relay.fill(Arc::clone(&self.teller)));
        let (jobs, pool) = (Arc::clone(&self.jobs), self.pool.clone());
        let worker = tokio::spawn(async move {
            loop {
                // What fails is run again.
                let _ = run_owed_notices(&jobs, &pool).await;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        *self.worker.lock() = Some(Worker(worker));
    }

    /// Runs what the server's jobs have to do now once: what each that failed says.
    async fn run_jobs(&self) -> TestResult<Vec<String>> {
        Ok(run_owed_notices(&self.jobs, &self.pool).await?)
    }

    /// Has the emails to these people refused from here on, and those to everybody else taken.
    fn refuse(&self, people: &[&'static str]) {
        *self.mailbox.refused.lock() = people.to_vec();
    }

    /// The same, before the server handed its hooks what tells people, and runs its jobs.
    async fn not_telling() -> TestResult<Option<Self>> {
        Self::on_a_server_that_signs(true).await
    }

    /// A server with a key to sign what the buttons of its messages carry, or without one.
    async fn on_a_server_that_signs(signs: bool) -> TestResult<Option<Self>> {
        ou_testkit::trace_everything();
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        ou_workers::PgQueueBackend::new(pool.clone())
            .ensure_schema()
            .await?;
        seed(&pool).await?;

        let relay = ScheduleChangeTellerRelay::default();
        let channels = Arc::new(RecordedChannels::default());
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let service = service_over(&pool, &relay, &channels, &workflows)?;

        let (slack, mattermost) = (ChatCalls::default(), ChatCalls::default());
        let to_slack = Router::new().fallback(as_slack);
        let slack_url = served(to_slack.with_state(Arc::clone(&slack))).await?;
        let slack_client = SlackClient::new(format!("{slack_url}/api"), false);
        let to_mattermost = Router::new().fallback(as_mattermost);
        let mattermost_url = served(to_mattermost.with_state(Arc::clone(&mattermost))).await?;
        let own_servers = SsrfPolicy {
            allow_private_networks: true,
            allowlist: Vec::from_iter(AllowlistEntry::parse("127.0.0.1")),
            ..SsrfPolicy::default()
        };

        let mailbox = Arc::new(Mailbox::default());
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(ToMailbox(Arc::clone(&mailbox))),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings {
                branding: None,
                is_billing_enabled: false,
                server_support_email: None,
                year: None,
            },
            format!("https://{HOST}/admin"),
        ));
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(LocalCacheBackend::new(1_000)),
        )
        .with_env(Arc::new(EnvSource::from_pairs([
            ("HTTP_PROTOCOL", "https"),
            ("HOST", HOST),
        ])))
        .with_mail_service(mail);
        let dispatcher = ChannelDispatcher::from_executor_deps(&deps)
            .with_slack_client(slack_client.clone())
            .with_ssrf_policy(own_servers.clone());
        let teller = Arc::new(
            teller_over(&pool, &service, &channels, dispatcher).with_bot_posts(
                WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
                    .with_slack_client(slack_client)
                    .with_ssrf_policy(own_servers),
            ),
        );

        let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
        auth.add_project(ProjectAuthState {
            project_id: PROJ.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let state = IncidentsDomainState::new(
            Arc::clone(&auth) as Arc<_>,
            Arc::new(PgIncidentsStore::new(pool.clone())),
            Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
            Arc::new(UnconfiguredAiDraftProvider),
            Arc::new(UnconfiguredTranscriptProvider),
            Arc::new(UndeliveredNotificationDispatcher),
            SECRET,
            Arc::new(SystemClock),
            IncidentsSharedParts::in_process(),
        );
        state.set_record_service(Arc::clone(&service));
        if signs {
            state.set_schedule_change_teller(Arc::clone(&teller));
        }
        let asks = Arc::new(teller.public_note_asks().clone());
        let mut jobs = DomainExecutorRegistry::ported_only();
        ou_workers::register_executors(&mut jobs, &deps.with_public_note_approvals(asks));
        Ok(Some(Self {
            worker: Mutex::default(),
            jobs: Arc::new(jobs),
            _db: db,
            pool,
            service,
            relay,
            teller,
            mailbox,
            slack,
            mattermost,
            mattermost_url,
            channels,
            workflows,
            app: build_router(state),
            auth,
        }))
    }

    pub(crate) async fn execute(&self, sql: impl Into<String>) -> TestResult {
        sqlx::raw_sql(AssertSqlSafe(sql.into()))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Writes a row as `user`, a member of the project, or as OneUptime.
    pub(crate) async fn create(
        &self,
        table: &str,
        row: Value,
        user: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let props = self.props(user).await?;
        let created = self
            .service
            .create(
                find_table(table).ok_or("no such table")?,
                object(row),
                &props,
                Vec::new(),
            )
            .await?
            .record;
        Ok(Uuid::parse_str(
            created.get("_id").and_then(Value::as_str).ok_or("no id")?,
        )?)
    }

    pub(crate) async fn update(
        &self,
        table: &str,
        id: Uuid,
        row: Value,
        user: Option<Uuid>,
    ) -> TestResult {
        let props = self.props(user).await?;
        let table = find_table(table).ok_or("no such table")?;
        let updated = self
            .service
            .update_one_by_id(table, id, object(row), None, &props)
            .await?;
        assert_eq!(updated, 1);
        Ok(())
    }

    pub(crate) async fn delete(&self, table: &str, id: Uuid) -> TestResult {
        let deleted = self
            .service
            .delete_by(
                find_table(table).ok_or("no such table")?,
                DeleteBy::by_id(id, InteractionProps::root()),
            )
            .await?;
        assert_eq!(deleted, 1);
        Ok(())
    }

    pub(crate) async fn props(&self, user: Option<Uuid>) -> TestResult<InteractionProps> {
        Ok(match user {
            Some(user) => {
                props_of_person_in_project(&self.pool, &user.to_string(), &PROJ.to_string()).await?
            }
            None => InteractionProps {
                tenant_id: Some(PROJ.to_string()),
                ..InteractionProps::root()
            },
        })
    }

    /// Adds an approval step of incidents' notes after the ones there are.
    pub(crate) async fn step(
        &self,
        name: &str,
        people: &[Uuid],
        teams: &[Uuid],
    ) -> TestResult<Uuid> {
        self.step_for("Incident", name, people, teams).await
    }

    pub(crate) async fn step_for(
        &self,
        event_type: &str,
        name: &str,
        people: &[Uuid],
        teams: &[Uuid],
    ) -> TestResult<Uuid> {
        self.create(
            "PublicNoteApprovalStep",
            json!({
                "projectId": PROJ, "eventType": event_type, "name": name,
                "approverUsers": ids(people), "approverTeams": ids(teams),
            }),
            None,
        )
        .await
    }

    /// Puts a step where `place_of` is.
    pub(crate) async fn move_step(&self, step: Uuid, place_of: Uuid) -> TestResult {
        self.service
            .move_in_list(
                find_table("PublicNoteApprovalStep").ok_or("no such table")?,
                step,
                place_of,
                &self.props(None).await?,
            )
            .await?;
        Ok(())
    }

    /// Ana writes a public note on the incident.
    async fn note(&self, text: &str) -> TestResult<Uuid> {
        self.create(
            "IncidentPublicNote",
            json!({ "projectId": PROJ, "incidentId": INCIDENT, "note": text }),
            Some(ANA),
        )
        .await
    }

    /// `POST /incident-public-note/<note>/<action>`, as `user`.
    async fn post(
        &self,
        user: Uuid,
        note: Uuid,
        action: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let path = format!("/incident-public-note/{note}/{action}");
        self.post_to(user, &path, body).await
    }

    /// `POST <path>`, as `user`.
    pub(crate) async fn post_to(
        &self,
        user: Uuid,
        path: &str,
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let (id, project) = (user.to_string(), PROJ.to_string());
        self.auth.set_user_global_permissions(
            &id,
            UserGlobalAccessPermission {
                project_ids: vec![project.clone()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        let teams: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "teamId" FROM "TeamMember" WHERE "userId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(user)
        .fetch_all(&self.pool)
        .await?;
        self.auth.set_user_tenant_permissions(
            &id,
            &project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
            teams.iter().map(Uuid::to_string).collect(),
        );
        let jwt = self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: id.clone(),
            session_id: Some(format!("session-{id}")),
            is_master_admin: false,
            exp: None,
        })?;
        let request = Request::post(path)
            .header("authorization", format!("Bearer {jwt}"))
            .header("tenantid", project)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Bob rejects the note.
    async fn reject(&self, note: Uuid) -> TestResult {
        let reason = json!({ "reason": "Say since when it is." });
        let (status, body) = self.post(BOB, note, "reject", reason).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(())
    }

    /// Ana sends the rejected note again as it is.
    async fn resubmit(&self, note: Uuid) -> TestResult {
        let (status, body) = self.post(ANA, note, "resubmit", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(())
    }

    async fn approve(&self, user: Uuid, note: Uuid) -> TestResult<Value> {
        let (status, body) = self.post(user, note, "approve", json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }

    /// Whether the note is on status pages, and its approval.
    async fn approval_of(&self, note: Uuid) -> TestResult<(bool, Option<String>, Value)> {
        Ok(sqlx::query_as(
            r#"SELECT "isPublished", "approvalStatus", COALESCE("approval", 'null'::jsonb)
               FROM "IncidentPublicNote" WHERE "_id" = $1"#,
        )
        .bind(note)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whom a note's rounds asked, as it is written down, by the way they were asked.
    pub(crate) async fn written_down(&self, note: Uuid) -> TestResult<Vec<(Uuid, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "userId", "kind" FROM "PublicNoteApprovalRequest"
               WHERE "noteId" = $1 ORDER BY "userId", "kind""#,
        )
        .bind(note)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Waits until somebody is being asked about the note: they are written down first, then what
    /// they are told is sent.
    async fn wait_until_asking(&self, note: Uuid) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.written_down(note).await?.is_empty() {
            if Instant::now() > deadline {
                return Err("nobody was asked for 20 seconds".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }

    /// The approval emails nobody looked at yet.
    fn unread(&self) -> Vec<EmailMessage> {
        self.mailbox
            .sent
            .lock()
            .iter()
            .filter(|email| email.subject.starts_with("Approval needed"))
            .cloned()
            .collect()
    }

    /// The next email that tells `name` how a note they sent was decided, which is waited for and
    /// taken off the list.
    pub(crate) async fn told_the_decision(&self, name: &str) -> TestResult<EmailMessage> {
        let address = format!("{name}@acme.test");
        let is_it = |email: &EmailMessage| {
            email.to == address && !email.subject.starts_with("Approval needed")
        };
        wait_until(&format!("an email to {name} about a decision"), || {
            self.mailbox.sent.lock().iter().any(is_it)
        })
        .await?;
        let mut sent = self.mailbox.sent.lock();
        let index = sent.iter().position(is_it).ok_or("no email")?;
        Ok(sent.remove(index))
    }

    /// Everybody who was emailed since the list was last emptied, once nobody is any more.
    pub(crate) async fn everybody_emailed(&self) -> TestResult<BTreeSet<String>> {
        self.settle().await?;
        let sent = self.mailbox.sent.lock();
        Ok(sent.iter().map(|email| email.to.clone()).collect())
    }

    /// Waits until nothing was sent or written down for a while.
    pub(crate) async fn settle(&self) -> TestResult {
        let mut last = None;
        loop {
            let asked: i64 =
                sqlx::query_scalar(r#"SELECT count(*) FROM "PublicNoteApprovalRequest""#)
                    .fetch_one(&self.pool)
                    .await?;
            let now = (
                asked,
                self.mailbox.sent.lock().len(),
                self.slack.lock().len(),
            );
            if last == Some(now) {
                return Ok(());
            }
            last = Some(now);
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    /// The approval emails sent since this was last asked: one to each of `people`, and to
    /// nobody else.
    pub(crate) async fn emailed(&self, people: &[&str]) -> TestResult<Vec<EmailMessage>> {
        let expected: BTreeSet<String> = people
            .iter()
            .map(|name| format!("{name}@acme.test"))
            .collect();
        wait_until(&format!("an email to each of {people:?}"), || {
            self.unread().len() >= expected.len()
        })
        .await?;
        self.settle().await?;
        let mut emails = self.unread();
        self.mailbox.sent.lock().clear();
        let to: Vec<&str> = emails.iter().map(|email| email.to.as_str()).collect();
        assert_eq!(to.len(), expected.len(), "asked {to:?}, not {expected:?}");
        assert_eq!(
            to.iter().map(ToString::to_string).collect::<BTreeSet<_>>(),
            expected
        );
        emails.sort_by(|one, other| one.to.cmp(&other.to));
        Ok(emails)
    }

    /// The next call Slack got, of `method`, taken off the list.
    pub(crate) async fn slack_got(&self, method: &str) -> TestResult<Value> {
        next_call(&self.slack, method).await
    }

    /// The next call Mattermost got, of `path`, taken off the list.
    pub(crate) async fn mattermost_got(&self, path: &str) -> TestResult<Value> {
        next_call(&self.mattermost, path).await
    }

    /// Has the person asked in Mattermost alone.
    pub(crate) async fn asked_in_mattermost(&self, user: Uuid) -> TestResult {
        let connection = json!({
            "serverUrl": self.mattermost_url, "accessToken": "bot-token",
            "teamId": "team0000000000000000000001", "botUserId": "bot00000000000000000000001",
        });
        self.execute(format!(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("projectId", "authToken", "workspaceType", "workspaceProjectId", "miscData", "version")
               VALUES ('{PROJ}', '{connection}', 'Mattermost', 'team0000000000000000000001', '{{}}', 1);
               INSERT INTO "UserMattermost" ("projectId", "userId", "mattermostUserId", "isVerified", "version")
               VALUES ('{PROJ}', '{user}', 'user0000000000000000000001', TRUE, 1);
               INSERT INTO "UserNotificationSetting" ("projectId", "userId", "eventType", "alertByEmail", "alertByPush", "alertByMattermost", "version")
               VALUES ('{PROJ}', '{user}', '{REQUESTED}', FALSE, FALSE, TRUE, 1);"#
        ))
        .await
    }

    /// Has the person asked in Slack alone, as `account`.
    pub(crate) async fn asked_in_slack(&self, user: Uuid, account: &str) -> TestResult {
        self.execute(format!(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("projectId", "authToken", "workspaceType", "workspaceProjectId", "miscData", "version")
               SELECT '{PROJ}', 'xoxb-acme', 'Slack', 'T_ACME', '{{}}', 1
               WHERE NOT EXISTS (SELECT 1 FROM "WorkspaceProjectAuthToken");
               INSERT INTO "UserSlack" ("projectId", "userId", "slackUserId", "isVerified", "version")
               VALUES ('{PROJ}', '{user}', '{account}', TRUE, 1);
               INSERT INTO "UserNotificationSetting" ("projectId", "userId", "eventType", "alertByEmail", "alertByPush", "alertBySlack", "version")
               VALUES ('{PROJ}', '{user}', '{REQUESTED}', FALSE, FALSE, TRUE, 1);"#
        ))
        .await
    }

    /// How many approval messages are kept to be replaced.
    async fn copies_kept(&self) -> TestResult<i64> {
        Ok(
            sqlx::query_scalar(r#"SELECT count(*) FROM "WorkspacePublicNoteApprovalMessage""#)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Waits until `count` approval messages are kept.
    pub(crate) async fn wait_for_copies(&self, count: i64) -> TestResult {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.copies_kept().await? != count {
            if Instant::now() > deadline {
                return Err(format!(
                    "{} approval messages are kept, not {count}",
                    self.copies_kept().await?
                )
                .into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }
}

pub(crate) async fn wait_until(what: &str, is_so: impl Fn() -> bool) -> TestResult {
    wait_at_most(20, what, is_so).await
}

async fn wait_at_most(seconds: u64, what: &str, is_so: impl Fn() -> bool) -> TestResult {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !is_so() {
        if Instant::now() > deadline {
            return Err(format!("waited {seconds} seconds for {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// The next call of `method` a chat's server got, taken off the list.
async fn next_call(calls: &ChatCalls, method: &str) -> TestResult<Value> {
    let position = || calls.lock().iter().position(|(called, _)| called == method);
    wait_until(&format!("a call of {method}"), || position().is_some()).await?;
    let index = position().ok_or("the call is gone")?;
    Ok(calls.lock().remove(index).1)
}

pub(crate) fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

pub(crate) fn ids(of: &[Uuid]) -> Value {
    of.iter().map(|id| json!({ "_id": id })).collect()
}

/// How it is written down that these people were asked, each by everything.
fn asked_by_everything(people: &[Uuid]) -> Vec<(Uuid, String)> {
    people
        .iter()
        .flat_map(|user| ["Chat", "Notifications"].map(|kind| (*user, kind.to_string())))
        .collect()
}

/// The text of a Slack message, and what its Approve button carries when it has one.
pub(crate) fn read_message(
    message: &Value,
) -> TestResult<(String, Option<PublicNoteApprovalValue>)> {
    let blocks: Vec<Value> = match &message["blocks"] {
        Value::String(blocks) => serde_json::from_str(blocks)?,
        blocks => blocks.as_array().cloned().unwrap_or_default(),
    };
    let text = blocks
        .iter()
        .filter_map(|block| block["text"]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let approve = blocks
        .iter()
        .filter_map(|block| block["elements"].as_array())
        .flatten()
        .find(|button| button["action_id"] == "ApprovePublicNote")
        .and_then(|button| button["value"].as_str())
        .and_then(|value| read_public_note_approval_value(value, SECRET));
    Ok((text, approve))
}

async fn seed(pool: &PgPool) -> TestResult {
    let mut sql = format!(
        r##"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ('{nil}', 1) ON CONFLICT ("_id") DO NOTHING;
           UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = 'smtp.test.local',
               "smtpPort" = 587, "smtpFromEmail" = 'alerts@oneuptime.com', "smtpFromName" = 'OneUptime'
           WHERE "_id" = '{nil}';
           INSERT INTO "Project" ("_id", "version", "name", "slug", "requireApprovalForIncidentPublicNotes")
           VALUES ('{PROJ}', 1, 'Acme', 'acme', TRUE);
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{STAFF}', 1, '{PROJ}', 'Staff', 'staff'),
                  ('{LEGAL}', 1, '{PROJ}', 'Legal', 'legal'),
                  ('{GUESTS}', 1, '{PROJ}', 'Guests', 'guests');
           INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission")
           VALUES (1, '{PROJ}', '{STAFF}', 'ProjectMember'),
                  (1, '{PROJ}', '{GUESTS}', 'ReadProjectMonitor');
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ('{state}', 1, '{PROJ}', 'Identified', 'identified', '#ff0000', 1, TRUE);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('{severity}', 1, '{PROJ}', 'Critical', 'critical', '#ff0000', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId",
               "incidentNumber", "incidentNumberWithPrefix")
           VALUES ('{INCIDENT}', 1, '{PROJ}', 'Checkout is down', 'checkout', '{state}', '{severity}', 42, 'INC-42');"##,
        nil = Uuid::nil(),
        state = Uuid::new_v4(),
        severity = Uuid::new_v4(),
    );
    for (name, id) in PEOPLE {
        let team = if id == EVE { GUESTS } else { STAFF };
        sql.push_str(&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
               VALUES ('{id}', 1, '{name}@acme.test', initcap('{name}'), '{name}', TRUE);
               INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{PROJ}', '{team}', '{id}', TRUE);
               INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "isVerified", "verificationCode")
               VALUES (1, '{PROJ}', '{id}', '{name}@acme.test', TRUE, '000000');
               INSERT INTO "UserNotificationEmailRollupSetting" ("version", "projectId", "userId", "isEnabled")
               VALUES (1, '{PROJ}', '{id}', FALSE);"#
        ));
    }
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

/// Adds somebody to a team, as `TeamMember` keeps it.
pub(crate) async fn join(world: &World, user: Uuid, team: Uuid, has_accepted: bool) -> TestResult {
    world
        .execute(format!(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, '{PROJ}', '{team}', '{user}', {has_accepted})"#
        ))
        .await
}

// --------------------------------------------------------- who is asked, and when

/// A note that is sent asks the people its first step names and the members of its teams, less
/// whoever sent it and whoever may not read it; each approval asks the step after it; and nobody
/// is asked twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_note_asks_the_people_of_each_step_in_turn() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    join(&world, DEE, LEGAL, true).await?;
    // Invited, but not on the team yet.
    join(&world, CY, LEGAL, false).await?;
    let support = world.step("Support", &[ANA, BOB, EVE], &[LEGAL]).await?;
    world.step("Communications", &[CY, BOB], &[]).await?;

    let note = world.note("Checkout is **slow**.").await?;
    let emails = world.emailed(&["bob", "dee"]).await?;
    assert_eq!(
        emails[0].subject,
        "Approval needed: public note on Incident INC-42 - Checkout is down"
    );
    for (email, because) in [
        (&emails[0], "You approve public notes for this step."),
        (
            &emails[1],
            "You are on a team that approves public notes for this step.",
        ),
    ] {
        assert!(email.html.contains(because), "{}", email.html);
        assert!(email.html.contains("Step 1 of 2 (Support)"));
        assert!(email.html.contains("Checkout is <strong>slow</strong>."));
        assert!(email.html.contains(&format!(
            "https://{HOST}/dashboard/{PROJ}/incidents/{INCIDENT}/public-notes"
        )));
    }
    // Eve cannot read the note: she is not told what it says, nor counted as asked.
    assert_eq!(
        world.written_down(note).await?,
        asked_by_everything(&[BOB, DEE])
    );

    // The step is written again and nothing about who approves changed: nobody is asked twice.
    world
        .update(
            "PublicNoteApprovalStep",
            support,
            json!({ "name": "Support" }),
            None,
        )
        .await?;
    world.emailed(&[]).await?;

    // Bob approves the first step, so he is not asked about the second.
    world.approve(BOB, note).await?;
    let emails = world.emailed(&["cy"]).await?;
    assert!(emails[0].html.contains("Step 2 of 2 (Communications)"));
    assert!(!world.approval_of(note).await?.0);

    world.approve(CY, note).await?;
    world.emailed(&[]).await?;
    let (is_published, status, _) = world.approval_of(note).await?;
    assert!(is_published);
    assert_eq!(status.as_deref(), Some("Approved"));
    Ok(())
}

/// Whoever a waiting note's step asks once the steps changed is asked, and only who was not
/// asked before: somebody added to the step, the people of a step put before it, those of the
/// step after one that was taken out, and whoever joined a team.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_approves_after_a_change_of_the_steps_is_asked() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let support = world.step("Support", &[BOB], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.emailed(&["bob"]).await?;

    // Somebody else is on the step.
    world
        .update(
            "PublicNoteApprovalStep",
            support,
            json!({ "approverUsers": ids(&[BOB, CY]) }),
            None,
        )
        .await?;
    world.emailed(&["cy"]).await?;

    // A step after it asks nobody yet, and asks once it is first. The one it was put before
    // asked its people already.
    let legal = world.step("Legal", &[], &[LEGAL]).await?;
    world.emailed(&[]).await?;
    join(&world, DEE, LEGAL, true).await?;
    world.move_step(legal, support).await?;
    let emails = world.emailed(&["dee"]).await?;
    assert!(emails[0].html.contains("Step 1 of 2 (Legal)"));
    world.move_step(support, legal).await?;
    world.emailed(&[]).await?;

    // The step it waits for is taken out: the next one asks, and it asked Dee already.
    world.delete("PublicNoteApprovalStep", support).await?;
    world.emailed(&[]).await?;

    // Somebody joins the team the step names (`ou-domain-core`'s hooks of `TeamMember` say so).
    join(&world, BOB, LEGAL, true).await?;
    world
        .teller
        .public_note_asks()
        .after_team_members_changed(&[PROJ]);
    world.emailed(&["bob"]).await?;

    // Steps of another kind of note are none of this note's.
    world
        .step_for("ScheduledMaintenance", "Ops", &[CY], &[])
        .await?;
    world.emailed(&[]).await?;

    // A new step takes nobody's place: it waits for Legal, then for the new one.
    world.step("Communications", &[CY], &[]).await?;
    world.emailed(&[]).await?;
    world.approve(DEE, note).await?;
    world.emailed(&["cy"]).await?;
    Ok(())
}

/// A step is asked again in each round: a rejected note that is sent again, and a note whose
/// text changed, wait for the first step anew. An edit of a published note is asked about as
/// one; dropped, nobody is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_round_asks_again() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.step("Support", &[BOB], &[]).await?;
    world.step("Communications", &[CY], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.emailed(&["bob"]).await?;
    world.approve(BOB, note).await?;
    world.emailed(&["cy"]).await?;

    // Its text changes: the approval of the old one is not one of the new.
    world
        .update(
            "IncidentPublicNote",
            note,
            json!({ "note": "Checkout is down." }),
            Some(ANA),
        )
        .await?;
    let emails = world.emailed(&["bob"]).await?;
    assert!(emails[0].html.contains("Checkout is down."));

    // Rejected, and sent again as it was, by the person who sent it before.
    world.reject(note).await?;
    world.emailed(&[]).await?;
    let sent_at = world.approval_of(note).await?.2["submittedAt"].clone();
    world.resubmit(note).await?;
    world.emailed(&["bob"]).await?;
    let (_, status, round) = world.approval_of(note).await?;
    assert_eq!(status.as_deref(), Some("WaitingForApproval"));
    assert_ne!(round["submittedAt"], sent_at);
    assert_eq!(round["approvals"], json!([]));

    world.approve(BOB, note).await?;
    world.emailed(&["cy"]).await?;
    world.approve(CY, note).await?;
    world.emailed(&[]).await?;

    // An edit of it, now that it is published.
    let edit = json!({ "note": "Checkout was down." });
    world
        .update("IncidentPublicNote", note, edit, Some(ANA))
        .await?;
    let emails = world.emailed(&["bob"]).await?;
    assert!(emails[0]
        .html
        .contains("An edit of a public note on Incident INC-42 is waiting for your approval."));
    assert!(emails[0].html.contains("Checkout was down."));
    // Written back to what is published: nothing waits any more.
    let back = json!({ "note": "Checkout is down." });
    world
        .update("IncidentPublicNote", note, back, Some(ANA))
        .await?;
    world.emailed(&[]).await?;
    assert_eq!(
        world.approval_of(note).await?.1.as_deref(),
        Some("Approved")
    );
    Ok(())
}

/// Somebody who could not be asked is not written down as asked: the next run of the job asks them,
/// and nobody else a second time.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn somebody_who_could_not_be_asked_is_asked_by_the_next_run() -> TestResult {
    let world = ou_testkit::or_skip!(World::not_telling().await?);
    world.step("Support", &[BOB, CY], &[]).await?;
    let note = world.note("Checkout is slow.").await?;

    world
        .execute(r#"ALTER TABLE "UserNotificationSetting" RENAME TO "Unreadable""#)
        .await?;
    assert_eq!(world.run_jobs().await?.len(), 1);
    assert_eq!(world.written_down(note).await?, []);
    world
        .execute(r#"ALTER TABLE "Unreadable" RENAME TO "UserNotificationSetting""#)
        .await?;

    // Bob's email is refused, and Cy is asked all the same.
    world.refuse(&["bob"]);
    assert_eq!(world.run_jobs().await?.len(), 1);
    world.emailed(&["cy"]).await?;
    assert_eq!(world.written_down(note).await?, asked_by_everything(&[CY]));

    world.refuse(&[]);
    assert!(world.run_jobs().await?.is_empty());
    world.emailed(&["bob"]).await?;
    assert!(world.run_jobs().await?.is_empty());
    world.emailed(&[]).await?;
    Ok(())
}

/// Whoever could not be asked before the note was decided is not asked late: only its sender hears
/// of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_is_asked_late_about_a_note_that_was_decided() -> TestResult {
    let world = ou_testkit::or_skip!(World::not_telling().await?);
    world.step("Support", &[BOB, CY], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.refuse(&["bob", "cy"]);
    assert_eq!(world.run_jobs().await?.len(), 1);

    world.approve(CY, note).await?;
    world.refuse(&[]);
    assert!(world.run_jobs().await?.is_empty());
    let told = world.told_the_decision("ana").await?;
    assert!(told.subject.starts_with("Approved: "), "{}", told.subject);
    world.emailed(&[]).await?;
    assert_eq!(world.written_down(note).await?, []);
    Ok(())
}

/// Whoever sent a note and could not be told how it was decided is told by the next run, once. That
/// it was rejected is no news any more once it was sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_sent_a_note_hears_the_decision_by_a_later_run() -> TestResult {
    let world = ou_testkit::or_skip!(World::not_telling().await?);
    world.step("Support", &[BOB], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    assert!(world.run_jobs().await?.is_empty());
    world.emailed(&["bob"]).await?;

    world.reject(note).await?;
    world.refuse(&["ana"]);
    assert_eq!(world.run_jobs().await?.len(), 1);
    world.refuse(&[]);
    assert!(world.run_jobs().await?.is_empty());
    let told = world.told_the_decision("ana").await?;
    assert!(told.subject.starts_with("Rejected: "), "{}", told.subject);
    assert!(world.run_jobs().await?.is_empty());
    assert_eq!(world.everybody_emailed().await?, BTreeSet::new());

    world.resubmit(note).await?;
    world.reject(note).await?;
    world.refuse(&["ana"]);
    assert_eq!(world.run_jobs().await?.len(), 1);
    world.resubmit(note).await?;
    world.refuse(&[]);
    assert!(world.run_jobs().await?.is_empty());
    let asked = BTreeSet::from(["bob@acme.test".to_string()]);
    assert_eq!(world.everybody_emailed().await?, asked);
    Ok(())
}

/// Somebody new on a step who could not be asked when the step changed is asked by the job.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn somebody_new_on_a_step_who_could_not_be_asked_is_asked_later() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let support = world.step("Support", &[BOB], &[]).await?;
    world.note("Checkout is slow.").await?;
    world.emailed(&["bob"]).await?;

    world.refuse(&["cy"]);
    world
        .update(
            "PublicNoteApprovalStep",
            support,
            json!({ "approverUsers": ids(&[BOB, CY]) }),
            None,
        )
        .await?;
    wait_until("an email to Cy that is refused", || {
        !world.mailbox.turned_away.lock().is_empty()
    })
    .await?;
    world.refuse(&[]);
    world.emailed(&["cy"]).await?;
    Ok(())
}

/// A note that was written where nothing tells people counts nobody as asked: its approvers are
/// asked once the server's jobs run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_counts_as_asked_while_nobody_can_be_told() -> TestResult {
    let world = ou_testkit::or_skip!(World::not_telling().await?);
    world.step("Support", &[BOB], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.settle().await?;
    assert_eq!(world.written_down(note).await?, []);
    assert_eq!(world.unread().len(), 0);

    world.start_telling();
    world.emailed(&["bob"]).await?;
    Ok(())
}

/// Whoever saves a note or a step does not wait for the emails it sends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_does_not_wait_for_the_people_it_asks() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let closed = world.mailbox.gate.acquire().await?;
    let support = world.step("Support", &[BOB], &[]).await?;
    let saves = async {
        let note = world.note("Checkout is slow.").await?;
        world
            .update(
                "PublicNoteApprovalStep",
                support,
                json!({ "approverUsers": ids(&[BOB, CY]) }),
                None,
            )
            .await?;
        world.wait_until_asking(note).await?;
        world.approve(BOB, note).await
    };
    tokio::time::timeout(Duration::from_secs(20), saves).await??;
    assert_eq!(world.unread().len(), 0);
    drop(closed);
    wait_until("Bob's email", || {
        world
            .unread()
            .iter()
            .any(|email| email.to == "bob@acme.test")
    })
    .await?;
    Ok(())
}

/// Asking many people takes a while, one after the other. Once the note is decided, whoever's
/// turn did not come yet is not asked about it any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_else_is_asked_once_a_note_is_decided() -> TestResult {
    let world = ou_testkit::or_skip!(World::not_telling().await?);
    // Its step was there before, so nothing but the note asks these two.
    world.step("Support", &[BOB, CY], &[]).await?;
    world.start_telling();

    let closed = world.mailbox.gate.acquire().await?;
    let note = world.note("Checkout is slow.").await?;
    world.wait_until_asking(note).await?;
    world.approve(CY, note).await?;
    drop(closed);
    world.emailed(&["bob"]).await?;
    assert_eq!(world.written_down(note).await?, asked_by_everything(&[BOB]));
    Ok(())
}

/// A change of the steps looks after the fifty waiting notes that changed last, so that a
/// project with thousands of them does not send thousands of emails at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_of_the_steps_follows_up_the_fifty_notes_changed_last() -> TestResult {
    // Bob's step and the notes, as a server that asked nobody left them.
    let world = ou_testkit::or_skip!(World::not_telling().await?);
    let support = world.step("Support", &[BOB], &[]).await?;
    world
        .execute(format!(
            r#"INSERT INTO "IncidentPublicNote" ("version", "projectId", "incidentId", "note", "isPublished",
                   "approvalStatus", "approval", "updatedAt")
               SELECT 1, '{PROJ}', '{INCIDENT}', 'Note ' || n, FALSE, 'WaitingForApproval',
                      '{{"submittedAt": "2026-06-01T10:00:00.000Z", "approvals": []}}',
                      now() - make_interval(mins => n)
               FROM generate_series(1, 53) n;"#
        ))
        .await?;
    world.start_telling();
    world
        .update(
            "PublicNoteApprovalStep",
            support,
            json!({ "approverUsers": ids(&[CY]) }),
            None,
        )
        .await?;
    let asked_about = || async {
        sqlx::query_scalar::<_, String>(
            r#"SELECT DISTINCT note."note" FROM "PublicNoteApprovalRequest" request
               JOIN "IncidentPublicNote" note ON note."_id" = request."noteId""#,
        )
        .fetch_all(&world.pool)
        .await
    };
    wait_at_most(60, "fifty emails", || world.unread().len() >= 50).await?;
    world.settle().await?;
    let asked: BTreeSet<String> = asked_about().await?.into_iter().collect();
    let last_fifty: BTreeSet<String> = (1..=50).map(|n| format!("Note {n}")).collect();
    assert_eq!(asked, last_fifty);
    assert_eq!(world.unread().len(), 50);
    Ok(())
}

// ------------------------------------------------- which step a waiting note is at

/// A step's approval stays that step's when the steps are put in another order: the note waits
/// for the first one that has not approved it, and is published only once every step has.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_step_moved_before_one_that_approved_still_has_to_approve() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let support = world.step("Support", &[BOB], &[]).await?;
    let legal = world.step("Legal", &[CY], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.emailed(&["bob"]).await?;
    world.approve(BOB, note).await?;
    world.emailed(&["cy"]).await?;

    world.move_step(legal, support).await?;
    let (status, body) = world.post(BOB, note, "approve", json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(!world.approval_of(note).await?.0);

    // A step put in front of both has to approve it too, and is asked.
    let communications = world.step("Communications", &[DEE], &[]).await?;
    world.move_step(communications, legal).await?;
    let emails = world.emailed(&["dee"]).await?;
    assert!(emails[0].html.contains("Step 1 of 3 (Communications)"));
    world.approve(DEE, note).await?;
    let (is_published, _, round) = world.approval_of(note).await?;
    assert!(!is_published);
    let steps: Vec<&str> = round["approvals"]
        .as_array()
        .ok_or("approvals")?
        .iter()
        .filter_map(|given| given["stepId"].as_str())
        .collect();
    assert_eq!(steps, [support.to_string(), communications.to_string()]);

    // Support is taken out once it approved: what it said is kept, and Legal publishes the note.
    world.delete("PublicNoteApprovalStep", support).await?;
    world.approve(CY, note).await?;
    let (is_published, status, round) = world.approval_of(note).await?;
    assert!(is_published);
    assert_eq!(status.as_deref(), Some("Approved"));
    let steps: Vec<&Value> = round["approvals"]
        .as_array()
        .ok_or("approvals")?
        .iter()
        .map(|given| &given["stepId"])
        .collect();
    assert_eq!(
        steps,
        [&json!(support), &json!(communications), &json!(legal)]
    );
    Ok(())
}

/// The step a note waited for is taken out once every other step approved it: nothing publishes
/// it by itself, its last step is asked again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn taking_out_the_step_a_note_waits_for_publishes_nothing() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.step("Support", &[BOB, DEE], &[]).await?;
    let legal = world.step("Legal", &[CY], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.emailed(&["bob", "dee"]).await?;
    world.approve(BOB, note).await?;
    world.emailed(&["cy"]).await?;

    world.delete("PublicNoteApprovalStep", legal).await?;
    // Dee was asked about the step before Bob approved it, and is asked about it once more.
    world.emailed(&["dee"]).await?;
    assert!(!world.approval_of(note).await?.0);
    world.approve(DEE, note).await?;
    assert!(world.approval_of(note).await?.0);
    Ok(())
}

/// A step approved in a chat is written by OneUptime, in other words than in the Dashboard: it
/// counts all the same, and the next step is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_given_in_chat_counts() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let support = world.step("Support", &[BOB], &[]).await?;
    world.step("Legal", &[CY], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.emailed(&["bob"]).await?;

    let mut round = world.approval_of(note).await?.2;
    round["approvals"] = json!([{
        "stepId": support, "stepName": "Support", "userId": BOB,
        "approvedAt": "2026-06-01T10:00:00.000Z",
    }]);
    world
        .update(
            "IncidentPublicNote",
            note,
            json!({ "approval": round }),
            None,
        )
        .await?;
    world.emailed(&["cy"]).await?;
    world.approve(CY, note).await?;
    assert!(world.approval_of(note).await?.0);
    Ok(())
}

// -------------------------------------------------------- the messages in Slack

/// Somebody asked in Slack gets the note with its buttons, once; and when the note is decided,
/// they are not asked any more, or it is deleted, the message says so in its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_in_slack_says_what_became_of_the_note() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.asked_in_slack(BOB, "U0BOB").await?;
    let support = world.step("Support", &[BOB, CY], &[]).await?;
    world.step("Legal", &[DEE], &[]).await?;

    let note = world.note("Checkout is slow.").await?;
    let asked = world.slack_got("chat.postMessage").await?;
    assert_eq!(asked["channel"], "U0BOB");
    let (text, approve) = read_message(&asked)?;
    assert!(text.contains("Approval needed: public note on"), "{text}");
    assert!(text.contains("Checkout is slow."), "{text}");
    assert!(
        text.contains("*Ana* sent it for approval. It waits for step 1 of 2 (Support): Bob, Cy."),
        "{text}"
    );
    let approve = approve.ok_or("an Approve button signed by this server")?;
    assert_eq!(
        (approve.note_id, approve.step_id.as_str(), approve.is_final),
        (note, &*support.to_string(), false)
    );
    world.wait_for_copies(1).await?;
    // Where it landed is kept once, not in both places.
    let live: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "WorkspaceLiveMessage""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!(live, 0);

    // Cy approves it in the Dashboard.
    world.emailed(&["cy"]).await?;
    world.approve(CY, note).await?;
    let replaced = world.slack_got("chat.update").await?;
    assert_eq!(replaced["channel"], "D-U0BOB");
    let (text, approve) = read_message(&replaced)?;
    assert!(
        text.contains("was approved for step 1 of 2 (Support) by *Cy* at "),
        "{text}"
    );
    assert!(
        text.contains("It waits for step 2 of 2 (Legal): Dee."),
        "{text}"
    );
    assert_eq!(approve, None);
    world.wait_for_copies(0).await?;

    // Another note, which Bob is taken off the step of.
    let second = world.note("Search is slow.").await?;
    world.slack_got("chat.postMessage").await?;
    world.wait_for_copies(1).await?;
    world
        .update(
            "PublicNoteApprovalStep",
            support,
            json!({ "approverUsers": ids(&[CY]) }),
            None,
        )
        .await?;
    let (text, _) = read_message(&world.slack_got("chat.update").await?)?;
    assert!(
        text.contains("You are no longer asked to approve this public note on"),
        "{text}"
    );
    world.wait_for_copies(0).await?;
    // Put back on it, he is asked again there: he has no message to press any more.
    world
        .update(
            "PublicNoteApprovalStep",
            support,
            json!({ "approverUsers": ids(&[CY, BOB]) }),
            None,
        )
        .await?;
    world.slack_got("chat.postMessage").await?;
    world.wait_for_copies(1).await?;

    // The note is deleted, and with it whom it asked.
    world.delete("IncidentPublicNote", second).await?;
    let (text, _) = read_message(&world.slack_got("chat.update").await?)?;
    assert!(text.contains("This public note on"), "{text}");
    assert!(text.contains("was deleted."), "{text}");
    assert_eq!(world.copies_kept().await?, 0);
    assert_eq!(world.written_down(second).await?, []);

    // The incident is deleted, and its notes with it.
    world.note("Payments are slow.").await?;
    world.slack_got("chat.postMessage").await?;
    world.wait_for_copies(1).await?;
    world.delete("Incident", INCIDENT).await?;
    let (text, _) = read_message(&world.slack_got("chat.update").await?)?;
    assert!(text.contains("This public note was deleted."), "{text}");
    world.settle().await?;
    assert_eq!(*world.slack.lock(), []);
    Ok(())
}

/// Without a key the server cannot tell its own button from a made-up one, so it sends none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_server_without_a_signing_key_asks_without_buttons() -> TestResult {
    let world = ou_testkit::or_skip!(World::on_a_server_that_signs(false).await?);
    world.start_telling();
    world.asked_in_slack(BOB, "U0BOB").await?;
    world.asked_in_mattermost(CY).await?;
    world.step("Support", &[BOB, CY], &[]).await?;
    world.note("Checkout is slow.").await?;
    let in_slack = world.slack_got("chat.postMessage").await?;
    let in_mattermost = world.mattermost_got("posts").await?;
    assert_eq!(in_mattermost["props"], Value::Null, "{in_mattermost}");
    for asked in [in_slack, in_mattermost] {
        let asked = asked.to_string();
        assert!(!asked.contains("ApprovePublicNote"), "{asked}");
        assert!(asked.contains("/public-notes"), "{asked}");
    }
    assert_eq!(world.copies_kept().await?, 0);
    Ok(())
}

/// A message is replaced through the connection it was sent through: the token of another
/// workspace, connected since, is never used on it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_of_another_workspace_is_left_alone() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    world.asked_in_slack(BOB, "U0BOB").await?;
    world.step("Support", &[BOB, CY], &[]).await?;
    let note = world.note("Checkout is slow.").await?;
    world.slack_got("chat.postMessage").await?;
    world.wait_for_copies(1).await?;

    world
        .execute(r#"UPDATE "WorkspaceProjectAuthToken" SET "workspaceProjectId" = 'T_OTHER'"#)
        .await?;
    world.approve(CY, note).await?;
    world.wait_for_copies(0).await?;
    world.settle().await?;
    assert_eq!(*world.slack.lock(), []);
    Ok(())
}
