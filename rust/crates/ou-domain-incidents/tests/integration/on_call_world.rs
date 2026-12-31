//! The server the tests of whole pages run on: records are made and changed through the service
//! every write of the Dashboard and the API runs through, with its hooks; runs are started as
//! they are written; and the mail of each page is kept. No job runs unless a test runs it.
//!
//! Ada, Bob, Cat, Dan and Fay are members of the project, and each is emailed at once about every
//! kind of record. Eve is no member.

use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_ai::{AiLogRequest, AiLogResponse, FirstResponder, ProjectLlm, ProjectLlmRelay};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::workspace_messaging::WorkspaceMessagingRelay;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
    UserType,
};
use ou_domain_incidents::custom_channel_actions::{
    act, CustomChannelActionAnswer, CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
};
use ou_domain_incidents::escalation::{
    EscalationEngine, TriggeredRecordKind, PAGING_LEVEL_MESSAGE_START,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, MeasuredRecordKind, MeasurementAndAnalyticsSink,
};
use ou_domain_incidents::live_notifications::LiveNotificationDispatcher;
use ou_domain_incidents::on_their_way;
use ou_domain_incidents::paging_feed::PagingFeed;
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::execute_pending::{execute_pending_runs, ExecutePendingDeps};
use ou_domain_incidents::policy_runs::in_flight::level_in_flight;
use ou_domain_incidents::policy_runs::page_again::{
    page_again_after_ack_timeout, PageAgainDeps, PageAgainTickReport,
};
use ou_domain_incidents::policy_runs::run_message::RunMessageConfig;
use ou_domain_incidents::policy_runs::run_starter::{RunStarter, RunStarterRelay, RunTeller};
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_domain_incidents::policy_runs::user_on_call_pending::{
    execute_pending_user_on_call_logs, UserOnCallPendingDeps,
};
use ou_domain_incidents::schedule_math::{
    LayerConfig, RestrictionTimes, RotationInterval, RotationUnit, UserOverrideRecord,
};
use ou_domain_incidents::state::{
    EscalationRuleRecord, IncidentsDomainState, IncidentsSharedParts, NotificationDispatcher,
    OnCallPolicyRecord, OnCallScheduleRecord, OnCallStore, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, StoredScheduleLayer, StoredScheduleLayerUser, StoredUserOverride,
    SystemClock,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{
    register_model_hooks as register_base_model_hooks, DashboardUrl, ModelHookDeps,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::testing::run_owed_notices;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration as StdDuration;
use tokio::sync::RwLock;
use tower::ServiceExt as _;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(crate) const PROJECT: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1101);
pub(crate) const ADA: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2201);
pub(crate) const BOB: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2202);
pub(crate) const CAT: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2203);
pub(crate) const DAN: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2204);
/// No member of the project.
pub(crate) const EVE: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2205);
pub(crate) const FAY: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2206);
/// The team everybody who is a member is in.
pub(crate) const TEAM: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3301);

/// The people, their names and the part of their addresses before the "@".
const PEOPLE: [(Uuid, &str, &str); 6] = [
    (ADA, "Ada Lovelace", "ada"),
    (BOB, "Bob Kahn", "bob"),
    (CAT, "Cat Stevens", "cat"),
    (DAN, "Dan Rather", "dan"),
    (EVE, "Eve Curie", "eve"),
    (FAY, "Fay Wray", "fay"),
];

/// The server's encryption secret.
pub(crate) const SECRET: &str = "test-secret";

/// How long a test waits for what happens behind a request: far longer than it takes, far less
/// than the minute the job that pages overdue runs waits.
const SOON: StdDuration = StdDuration::from_secs(20);

/// The kinds of record an on-call policy pages about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Incident,
    Alert,
    IncidentEpisode,
    AlertEpisode,
}

impl Kind {
    pub(crate) const ALL: [Self; 4] = [
        Self::Incident,
        Self::Alert,
        Self::IncidentEpisode,
        Self::AlertEpisode,
    ];

    pub(crate) const fn record_kind(self) -> TriggeredRecordKind {
        match self {
            Self::Incident => TriggeredRecordKind::Incident,
            Self::Alert => TriggeredRecordKind::Alert,
            Self::IncidentEpisode => TriggeredRecordKind::IncidentEpisode,
            Self::AlertEpisode => TriggeredRecordKind::AlertEpisode,
        }
    }

    /// What the paths of the API call this kind of record.
    pub(crate) fn slug(self) -> &'static str {
        self.record_kind().as_slug()
    }

    pub(crate) const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::AlertEpisode => "AlertEpisode",
        }
    }

    /// What a run about this kind of record tells people of.
    pub(crate) const fn event_type(self) -> &'static str {
        match self {
            Self::Incident => "Incident Created",
            Self::Alert => "Alert Created",
            Self::IncidentEpisode => "Incident Episode Created",
            Self::AlertEpisode => "Alert Episode Created",
        }
    }

    /// The column of a run that names the record it pages about.
    pub(crate) const fn triggered_by(self) -> &'static str {
        match self {
            Self::Incident => "triggeredByIncidentId",
            Self::Alert => "triggeredByAlertId",
            Self::IncidentEpisode => "triggeredByIncidentEpisodeId",
            Self::AlertEpisode => "triggeredByAlertEpisodeId",
        }
    }

    pub(crate) const fn is_of_alerts(self) -> bool {
        matches!(self, Self::Alert | Self::AlertEpisode)
    }

    pub(crate) const fn severity_column(self) -> &'static str {
        if self.is_of_alerts() {
            "alertSeverityId"
        } else {
            "incidentSeverityId"
        }
    }

    pub(crate) const fn state_column(self) -> &'static str {
        if self.is_of_alerts() {
            "currentAlertStateId"
        } else {
            "currentIncidentStateId"
        }
    }

    /// The table the record's changes of state are in, with its columns for the record and for
    /// the state it moved to.
    pub(crate) const fn state_timeline(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Incident => ("IncidentStateTimeline", "incidentId", "incidentStateId"),
            Self::Alert => ("AlertStateTimeline", "alertId", "alertStateId"),
            Self::IncidentEpisode => (
                "IncidentEpisodeStateTimeline",
                "incidentEpisodeId",
                "incidentStateId",
            ),
            Self::AlertEpisode => (
                "AlertEpisodeStateTimeline",
                "alertEpisodeId",
                "alertStateId",
            ),
        }
    }

    /// The type of the rules of each person that a page about this kind of record goes by.
    pub(crate) const fn rule_type(self) -> &'static str {
        match self {
            Self::Incident => "When incident on-call policy is executed",
            Self::Alert => "When alert on-call policy is executed",
            Self::IncidentEpisode => "When incident episode on-call policy is executed",
            Self::AlertEpisode => "When alert episode on-call policy is executed",
        }
    }

    /// The kind of episode its records are put in.
    pub(crate) const fn episode(self) -> Self {
        match self {
            Self::Incident | Self::IncidentEpisode => Self::IncidentEpisode,
            Self::Alert | Self::AlertEpisode => Self::AlertEpisode,
        }
    }

    /// The table that says which episodes a record of its kind is in, and the column that names
    /// the record.
    pub(crate) const fn membership(self) -> (&'static str, &'static str) {
        match self {
            Self::Incident | Self::IncidentEpisode => ("IncidentEpisodeMember", "incidentId"),
            Self::Alert | Self::AlertEpisode => ("AlertEpisodeMember", "alertId"),
        }
    }

    /// The project's severities of this kind of record.
    pub(crate) const fn severity(self, severity: Severity) -> Uuid {
        let base = if self.is_of_alerts() {
            0x4444_4444_4444_4444_8444_4444_4444_4410
        } else {
            0x4444_4444_4444_4444_8444_4444_4444_4400
        };
        Uuid::from_u128(base + severity as u128)
    }

    /// The project's states of this kind of record.
    pub(crate) const fn state(self, state: State) -> Uuid {
        let base = if self.is_of_alerts() {
            0x5555_5555_5555_4555_8555_5555_5555_5510
        } else {
            0x5555_5555_5555_4555_8555_5555_5555_5500
        };
        Uuid::from_u128(base + state as u128)
    }
}

/// The project's severities, the highest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Severity {
    Critical = 1,
    Low = 2,
}

/// The project's states, in order: `Investigating` is one the project added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum State {
    Created = 1,
    Acknowledged = 2,
    Investigating = 3,
    Resolved = 4,
}

/// The emails of the pages, in the order they were sent.
#[derive(Debug, Clone, Default)]
pub(crate) struct Mailbox {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    /// Held for writing, the mail service answers nobody.
    pub(crate) mail_service: Arc<RwLock<()>>,
    /// How many messages the mail service was handed and has not answered yet.
    in_hand: Arc<AtomicUsize>,
    /// Held for writing, the mail service takes each message and does not say so.
    pub(crate) receipts: Arc<RwLock<()>>,
    /// While it is set, the mail service takes no message and answers this.
    refusal: Arc<Mutex<Option<Refusal>>>,
    refused: Arc<AtomicUsize>,
    /// Whose emails alone it does not take, by the part of the address before the "@", and what
    /// it answers.
    refused_people: Arc<Mutex<HashMap<String, Refusal>>>,
}

/// What a mail service says when it does not take a message.
pub(crate) type Refusal = fn() -> EmailError;

impl Mailbox {
    /// Whom each email went to, by the part of the address before the "@", and its subject.
    pub(crate) fn sent(&self) -> Vec<(String, String)> {
        self.sent
            .lock()
            .iter()
            .map(|mail| {
                let person = mail.to.split('@').next().unwrap_or_default().to_string();
                (person, mail.subject.clone())
            })
            .collect()
    }

    /// Every email, as it was sent.
    pub(crate) fn letters(&self) -> Vec<EmailMessage> {
        self.sent.lock().clone()
    }

    /// Forgets the emails that were sent so far.
    pub(crate) fn empty(&self) {
        self.sent.lock().clear();
    }

    /// How many messages the mail service was handed and has not answered yet.
    pub(crate) fn in_hand(&self) -> usize {
        self.in_hand.load(Ordering::SeqCst)
    }

    /// Has the mail service refuse every message with `refusal`, or take them again.
    pub(crate) fn refuse(&self, refusal: Option<Refusal>) {
        *self.refusal.lock() = refusal;
    }

    /// How many messages it refused.
    pub(crate) fn refused(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }

    /// Has the mail service refuse the emails to `person` with `refusal`, or take them again.
    pub(crate) fn refuse_to(&self, person: &str, refusal: Option<fn() -> EmailError>) {
        let mut refused = self.refused_people.lock();
        refused.remove(person);
        refused.extend(refusal.map(|refusal| (person.to_string(), refusal)));
    }

    fn refusal_to(&self, address: &str) -> Option<fn() -> EmailError> {
        let person = address.split('@').next()?;
        self.refused_people.lock().get(person).copied()
    }

    /// What the emails to `person` say.
    pub(crate) fn read_by(&self, person: &str) -> Vec<String> {
        let sent = self.sent.lock();
        let theirs = sent
            .iter()
            .filter(|mail| mail.to.split('@').next() == Some(person));
        theirs.map(|mail| mail.html.clone()).collect()
    }

    /// Whom each email went to.
    pub(crate) fn people(&self) -> Vec<String> {
        self.sent().into_iter().map(|(person, _)| person).collect()
    }

    /// The text of each email that went to `person`.
    pub(crate) fn texts_for(&self, person: &str) -> Vec<String> {
        let to = format!("{person}@");
        let sent = self.sent.lock();
        let theirs = sent.iter().filter(|mail| mail.to.starts_with(&to));
        theirs.map(|mail| mail.html.clone()).collect()
    }
}

#[derive(Debug)]
struct Post(Mailbox);

#[async_trait]
impl MailTransport for Post {
    fn provider_name(&self) -> &'static str {
        "MockSendGrid"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.in_hand.fetch_add(1, Ordering::SeqCst);
        let _answers = self.0.mail_service.read().await;
        self.0.in_hand.fetch_sub(1, Ordering::SeqCst);
        let refusal = *self.0.refusal.lock();
        if let Some(refusal) = refusal {
            self.0.refused.fetch_add(1, Ordering::SeqCst);
            return Err(refusal());
        }
        if let Some(refusal) = self.0.refusal_to(&message.to) {
            return Err(refusal());
        }
        self.0.sent.lock().push(message.clone());
        let _receipt = self.0.receipts.read().await;
        Ok(Some("mock-msg-id".to_string()))
    }
}

#[async_trait]
impl MailTransports for Mailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Post(self.clone())))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Post(self.clone()))
    }
}

/// The records whose metrics - how long they took to be acknowledged among them - were written
/// anew.
#[derive(Debug, Default)]
pub(crate) struct Measured {
    records: Mutex<Vec<Uuid>>,
    /// None is measured while a test holds it.
    pub(crate) held: tokio::sync::Mutex<()>,
}

impl Measured {
    /// Those since it was last asked.
    pub(crate) fn take(&self) -> Vec<Uuid> {
        std::mem::take(&mut *self.records.lock())
    }
}

#[async_trait]
impl MeasurementAndAnalyticsSink for Measured {
    async fn refresh_measurements_and_metrics(
        &self,
        _: &PgService,
        _: MeasuredRecordKind,
        _: Uuid,
        records: &[Uuid],
    ) {
        let _turn = self.held.lock().await;
        self.records.lock().extend(records);
    }

    async fn record_incident_severity_change(&self, _: Uuid, _: Uuid, _: Uuid) {}

    async fn tombstone_deleted_records(&self, _: MeasuredRecordKind, _: Uuid, _: &[Uuid]) {}
}

fn mail_service(service: &Arc<PgService>, mail: &Mailbox) -> Arc<MailService> {
    let env = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test-key".to_string()),
            sendgrid_from_email: Some("noreply@example.com".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(service))),
        Arc::new(mail.clone()),
        env,
        EmailRenderSettings::default(),
        "https://oneuptime.example.com".to_string(),
    ))
}

/// One notification of a page, as the person's log keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Notified {
    /// The person's first name.
    pub(crate) person: String,
    /// The policy that paged them.
    pub(crate) policy: String,
    pub(crate) at: DateTime<Utc>,
}

/// A run, as a test reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) id: Uuid,
    pub(crate) policy: String,
    pub(crate) status: String,
    pub(crate) message: String,
}

/// A person's page, as the on-call logs show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Page {
    /// The person's first name.
    pub(crate) person: String,
    pub(crate) status: String,
    pub(crate) message: String,
    /// The first name of whoever answered it; "?" for a page that says when it was answered and
    /// not by whom.
    pub(crate) answered_by: Option<String>,
}

pub(crate) struct OnCallWorld {
    _db: TestPgDatabase,
    pub(crate) pool: PgPool,
    pub(crate) service: Arc<PgService>,
    pub(crate) cache: Arc<LocalCacheBackend>,
    pub(crate) mail: Mailbox,
    pub(crate) store: Arc<dyn OnCallStore>,
    /// What starts the pages of a level, of a page again and of a direct page.
    pub(crate) pager: Arc<LiveNotificationDispatcher>,
    /// What the job that runs people's rules sends with.
    pub(crate) live: Arc<LiveNotificationDispatcher>,
    pub(crate) starter: Arc<RunStarter>,
    pub(crate) measured: Arc<Measured>,
    /// What the crates below this one tell of the runs they write.
    pub(crate) run_feed: OnCallRunFeedRelay,
    /// The project's chats: a test that fills it sees what they are told.
    pub(crate) chats: WorkspaceMessagingRelay,
    pub(crate) run_messages: RunMessageConfig,
    /// What the hooks tell a change of who is on call through, once a test fills it.
    schedule_changes: ScheduleChangeTellerRelay,
    /// The same, for the server's requests.
    schedule_change_teller: OnceLock<Arc<ScheduleChangeTeller>>,
}

/// The services that take messages to phones and browsers, where a test stands in for them.
#[derive(Clone, Default)]
struct Services {
    expo: Option<ExpoPushClient>,
    /// Where Twilio's stand-in listens.
    twilio: Option<String>,
    /// Whether browsers may have a push service that the test runs.
    browsers_anywhere: bool,
}

impl Services {
    fn used_by(self, mut dispatcher: LiveNotificationDispatcher) -> LiveNotificationDispatcher {
        if let Some(expo) = self.expo {
            dispatcher = dispatcher.with_expo_push_client(expo);
        }
        if let Some(twilio) = self.twilio {
            dispatcher = dispatcher.with_twilio_base_url(twilio);
        }
        if self.browsers_anywhere {
            dispatcher = dispatcher.with_browsers_anywhere();
        }
        dispatcher
    }
}

/// A project's AI service that nothing holds back. No test here has it write anything.
#[derive(Debug)]
struct WillingAi;

#[async_trait]
impl ProjectLlm for WillingAi {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::Database("there is no model".to_string()))
    }
}

/// OneUptime AI on a server where only the project and the record can keep it from responding
/// first.
pub(crate) fn first_responder() -> FirstResponder {
    let ai = ProjectLlmRelay::new();
    ai.set(Arc::new(WillingAi));
    FirstResponder::new(ai, None)
}

/// Lets OneUptime AI investigate and fix the new incidents and alerts of `project` on its own,
/// and answers a cluster it can fix things on.
pub(crate) async fn let_ai_fix(pool: &PgPool, project: Uuid) -> TestResult<Uuid> {
    let cluster = Uuid::new_v4();
    run_sql(
        pool,
        format!(
            r#"UPDATE "Project" SET "enableAi" = true,
                   "enableAutomaticIncidentInvestigation" = true, "enableAutomaticIncidentRemediation" = true,
                   "enableAutomaticAlertInvestigation" = true, "enableAutomaticAlertRemediation" = true
               WHERE "_id" = '{project}';
               INSERT INTO "LlmProvider" ("version", "projectId", "name", "slug", "llmType")
               VALUES (1, '{project}', 'Model', 'model', 'OpenAI');
               INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier", "aiRemediationMode")
               VALUES ('{cluster}', 1, '{project}', 'production', 'production', 'production', 'Automatic');
               INSERT INTO "KubernetesAiAgent" ("version", "projectId", "kubernetesClusterId", "connectionStatus", "lastAliveAt")
               VALUES (1, '{project}', '{cluster}', 'connected', now());"#
        ),
    )
    .await?;
    Ok(cluster)
}

/// What OneUptime AI looks after: a monitor that tells whether a fix worked, and the cluster it
/// runs on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Site {
    pub(crate) monitor: Uuid,
    pub(crate) cluster: Uuid,
}

/// Whom a level of a policy names, and how many minutes it waits for one of them.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Level<'a> {
    pub(crate) people: &'a [Uuid],
    pub(crate) teams: &'a [Uuid],
    pub(crate) schedules: &'a [Uuid],
    /// Schedules whose next person it names.
    pub(crate) next_in: &'a [Uuid],
    pub(crate) minutes: i64,
}

/// A line of a run. People are named by their first names.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Line {
    pub(crate) policy: Option<String>,
    pub(crate) level: Option<String>,
    pub(crate) person: Option<String>,
    pub(crate) status: String,
    pub(crate) message: String,
    pub(crate) team: Option<String>,
    pub(crate) schedule: Option<String>,
    pub(crate) is_next: bool,
    pub(crate) covering_for: Option<String>,
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

/// The tables that a page and its messages are written in, each after those it points to.
const PAGES: [&str; 8] = [
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "UserOnCallLog",
    "UserOnCallLogTimeline",
    "EmailLog",
    "SmsLog",
    "ou_page_summaries",
    "ou_held_notifications",
];

pub(crate) async fn run_sql(pool: &PgPool, sql: String) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// The project, its people, severities and states, and the queue the follow-up jobs go to.
async fn seed(pool: &PgPool) -> TestResult {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut sql = format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{PROJECT}', 1, 'Acme', 'acme');
           INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre');"#
    );
    for kind in [Kind::Incident, Kind::Alert] {
        let table = kind.table();
        for (severity, name) in [(Severity::Critical, "Critical"), (Severity::Low, "Low")] {
            let id = kind.severity(severity);
            let order = severity as u8;
            sql.push_str(&format!(
                r#"INSERT INTO "{table}Severity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{id}', 1, '{PROJECT}', '{name}', '{name}-{table}', '#dc2626', {order});"#
            ));
        }
        for (state, name) in [
            (State::Created, "Created"),
            (State::Acknowledged, "Acknowledged"),
            (State::Investigating, "Investigating"),
            (State::Resolved, "Resolved"),
        ] {
            let id = kind.state(state);
            let order = state as u8;
            let is = |of: State| state == of;
            let (created, acknowledged, resolved) = (
                is(State::Created),
                is(State::Acknowledged),
                is(State::Resolved),
            );
            // Only an incident's state has a slug.
            let (slug_column, slug) = if kind == Kind::Incident {
                (r#""slug", "#, format!("'{name}', "))
            } else {
                ("", String::new())
            };
            sql.push_str(&format!(
                r#"INSERT INTO "{table}State" ("_id", "version", "projectId", "name", {slug_column}"color", "order",
                       "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES ('{id}', 1, '{PROJECT}', '{name}', {slug}'#dc2626', {order},
                       {created}, {acknowledged}, {resolved});"#
            ));
        }
    }
    for (user, name, address) in PEOPLE {
        sql.push_str(&format!(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ('{user}', 1, '{name}', '{address}@example.com', '{address}');"#
        ));
        if user != EVE {
            sql.push_str(&format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt")
                   VALUES (1, '{PROJECT}', '{TEAM}', '{user}', true, now());"#
            ));
        }
        sql.push_str(&format!(
            r#"INSERT INTO "UserEmail" ("version", "projectId", "userId", "email", "verificationCode", "isVerified")
               VALUES (1, '{PROJECT}', '{user}', '{address}@oncall.example.com', '123456', true);"#
        ));
    }
    run_sql(pool, sql).await
}

impl OnCallWorld {
    /// `None` when there is no database to test on.
    pub(crate) async fn new() -> TestResult<Option<Self>> {
        Self::made_with(PgPool::clone, Services::default()).await
    }

    /// [`Self::new`], with what starts pages reading and writing through the connections that
    /// `pool_of` makes.
    pub(crate) async fn with_pagers_pool(
        pool_of: impl FnOnce(&PgPool) -> PgPool,
    ) -> TestResult<Option<Self>> {
        Self::made_with(pool_of, Services::default()).await
    }

    /// [`Self::new`], with `expo` for the pushes to phones.
    pub(crate) async fn with_phones(expo: ExpoPushClient) -> TestResult<Option<Self>> {
        let services = Services {
            expo: Some(expo),
            ..Services::default()
        };
        Self::made_with(PgPool::clone, services).await
    }

    /// [`Self::new`], with what stands in for Twilio at `address`.
    pub(crate) async fn with_twilio(address: String) -> TestResult<Option<Self>> {
        let services = Services {
            twilio: Some(address),
            ..Services::default()
        };
        Self::made_with(PgPool::clone, services).await
    }

    /// [`Self::new`], with browsers whose push service a test runs itself.
    pub(crate) async fn with_browsers_anywhere() -> TestResult<Option<Self>> {
        let services = Services {
            browsers_anywhere: true,
            ..Services::default()
        };
        Self::made_with(PgPool::clone, services).await
    }

    async fn made_with(
        pool_of: impl FnOnce(&PgPool) -> PgPool,
        services: Services,
    ) -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let pagers = pool_of(&pool);
        let pools = (db, pool.clone(), pagers, pool);
        Ok(Some(Self::on_with(pools, services).await?))
    }

    /// One on `db`, a fresh one, which it asks over `pool`, what starts pages over `pagers`, and
    /// the service that sends the emails over `mails`.
    pub(crate) async fn on(
        db: TestPgDatabase,
        pool: PgPool,
        pagers: PgPool,
        mails: PgPool,
    ) -> TestResult<Self> {
        Self::on_with((db, pool, pagers, mails), Services::default()).await
    }

    /// [`Self::on`], with `services` for what goes to phones.
    async fn on_with(
        (db, pool, pagers, mails): (TestPgDatabase, PgPool, PgPool, PgPool),
        services: Services,
    ) -> TestResult<Self> {
        seed(&pool).await?;
        let dashboard = DashboardUrl::new(true, "oneuptime.example.com");
        let cache = Arc::new(LocalCacheBackend::new(500));
        let starter_relay = RunStarterRelay::default();
        let run_feed = OnCallRunFeedRelay::default();
        let measured = Arc::new(Measured::default());
        let chats = WorkspaceMessagingRelay::new();
        let dashboard_url = dashboard.clone();
        let schedule_changes = ScheduleChangeTellerRelay::default();
        let mut hooks = PgHookRegistry::new();
        register_base_model_hooks(
            &mut hooks,
            &ModelHookDeps::default()
                .with_postgres(pool.clone())
                .with_dashboard_url(dashboard.clone())
                .with_workspace_messaging(chats.clone())
                .with_on_call_run_feed(run_feed.clone()),
        )?;
        register_model_hooks(
            &mut hooks,
            &IncidentsHookDeps::new(false)
                .with_postgres(pool.clone())
                .with_dashboard_url(dashboard.clone())
                .with_schedule_change_teller(schedule_changes.clone())
                .with_workspace_messaging(chats.clone())
                .with_run_starter(starter_relay.clone())
                .with_first_responder(first_responder())
                .with_measurement_and_analytics_sink(
                    Arc::clone(&measured) as Arc<dyn MeasurementAndAnalyticsSink>
                )
                .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>),
        )?;
        let service_on = |pool: PgPool| {
            Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool, None)),
                PgServiceConfig {
                    hooks: hooks.clone(),
                    ..PgServiceConfig::default()
                },
            ))
        };
        let (service, email_records) = (service_on(pool.clone()), service_on(mails));
        let feed = PagingFeed::new(pool.clone(), Arc::clone(&service), dashboard)
            .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>);
        let feed = feed.with_workspace_messaging(Arc::new(chats.clone()));
        let mail = Mailbox::default();
        let dispatcher_on = |pool: PgPool| {
            let dispatcher = LiveNotificationDispatcher::new(
                pool,
                Some(mail_service(&email_records, &mail)),
                SECRET,
                None,
            )
            .with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>)
            .with_paging_feed(feed.clone())
            .with_public_base_url("https://oneuptime.example.com")
            .with_webhook_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
                ..SsrfPolicy::default()
            });
            Arc::new(services.clone().used_by(dispatcher))
        };
        let live = dispatcher_on(pool.clone());
        let pager = dispatcher_on(pagers);
        let store: Arc<dyn OnCallStore> =
            Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None).with_paging_feed(feed.clone()));
        let run_messages = RunMessageConfig::default();
        let run_messages = RunMessageConfig {
            dashboard_url,
            ..run_messages
        };
        let run_messages = RunMessageConfig {
            messaging: Some(Arc::new(chats.clone())),
            ..run_messages
        };
        let starter = Arc::new(RunStarter::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Arc::clone(&store),
            Arc::clone(&pager) as Arc<dyn NotificationDispatcher>,
            run_messages.clone(),
        ));
        starter_relay.fill(Arc::clone(&starter));
        run_feed.fill(Arc::new(RunTeller::new(feed, Arc::clone(&starter))));
        let world = Self {
            _db: db,
            pool,
            service,
            cache,
            mail,
            store,
            pager,
            live,
            starter,
            measured,
            run_feed,
            chats,
            run_messages,
            schedule_changes,
            schedule_change_teller: OnceLock::new(),
        };
        for (person, ..) in PEOPLE {
            world.notify(person, 0).await?;
        }
        Ok(world)
    }

    /// Has `person` emailed `after_minutes` after a page of theirs, about every kind of record.
    pub(crate) async fn notify(&self, person: Uuid, after_minutes: i32) -> TestResult {
        for kind in Kind::ALL {
            for severity in [Severity::Critical, Severity::Low] {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "UserNotificationRule" ("version", "projectId", "userId", "ruleType",
                           "{}", "userEmailId", "notifyAfterMinutes", "isOptOut")
                       SELECT 1, "projectId", "userId", $2, $3, "_id", $4, false
                       FROM "UserEmail" WHERE "userId" = $1"#,
                    kind.severity_column()
                )))
                .bind(person)
                .bind(kind.rule_type())
                .bind(kind.severity(severity))
                .bind(after_minutes)
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Has `policy` page again about a record that is not resolved `minutes` after it was
    /// acknowledged.
    pub(crate) async fn page_again_after(&self, policy: Uuid, minutes: i32) -> TestResult {
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicy" SET "acknowledgementTimeoutInMinutes" = $2 WHERE "_id" = $1"#,
        )
        .bind(policy)
        .bind(minutes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// A policy whose levels each page `people` and wait so many minutes for one of them.
    pub(crate) async fn policy(&self, name: &str, levels: &[(&[Uuid], i64)]) -> TestResult<Uuid> {
        let levels: Vec<Level> = levels
            .iter()
            .map(|(people, minutes)| Level {
                people,
                minutes: *minutes,
                ..Level::default()
            })
            .collect();
        self.policy_of(name, &levels).await
    }

    /// A policy of `levels`.
    pub(crate) async fn policy_of(&self, name: &str, levels: &[Level<'_>]) -> TestResult<Uuid> {
        let texts = |ids: &[Uuid]| ids.iter().map(Uuid::to_string).collect();
        let id = Uuid::new_v4();
        self.store
            .upsert_policy(OnCallPolicyRecord {
                id: id.to_string(),
                project_id: PROJECT.to_string(),
                name: name.to_string(),
                repeat_policy_if_no_one_acknowledges: false,
                repeat_policy_if_no_one_acknowledges_no_of_times: 0,
                owner_team_ids: Vec::new(),
            })
            .await?;
        for (order, level) in (1..).zip(levels) {
            self.store
                .upsert_escalation_rule(EscalationRuleRecord {
                    id: Uuid::new_v4().to_string(),
                    project_id: PROJECT.to_string(),
                    on_call_duty_policy_id: id.to_string(),
                    name: format!("Level {order}"),
                    order,
                    escalate_after_in_minutes: level.minutes,
                    user_ids: texts(level.people),
                    team_ids: texts(level.teams),
                    schedule_ids: texts(level.schedules),
                    next_in_rotation_schedule_ids: texts(level.next_in),
                })
                .await?;
        }
        Ok(id)
    }

    /// A team of the project. Each of `members` joined it.
    pub(crate) async fn team(&self, name: &str, members: &[Uuid]) -> TestResult<Uuid> {
        let team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(team)
        .bind(PROJECT)
        .bind(name)
        .execute(&self.pool)
        .await?;
        for member in members {
            self.add_to_team(team, *member, true).await?;
        }
        Ok(team)
    }

    /// Adds `person` to `team`: they joined it, or were invited and have not answered yet.
    pub(crate) async fn add_to_team(&self, team: Uuid, person: Uuid, joined: bool) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt")
               VALUES (1, $1, $2, $3, $4, CASE WHEN $4 THEN now() END)"#,
        )
        .bind(PROJECT)
        .bind(team)
        .bind(person)
        .bind(joined)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Takes `person` out of every team of the project: they are no member of it any more.
    pub(crate) async fn leave_project(&self, person: Uuid) -> TestResult {
        sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = $1"#)
            .bind(person)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// An on-call schedule that hands over each day: the first of `rotation` is on call today,
    /// the second is next. Nobody is on call in a schedule with nobody in it.
    pub(crate) async fn schedule(&self, name: &str, rotation: &[Uuid]) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let since = Utc::now() - Duration::hours(1);
        self.store
            .upsert_schedule(OnCallScheduleRecord {
                id: id.to_string(),
                project_id: PROJECT.to_string(),
                name: name.to_string(),
                timezone: Some("UTC".to_string()),
                layers: vec![StoredScheduleLayer {
                    id: Uuid::new_v4().to_string(),
                    name: "Layer".to_string(),
                    order: 1,
                    config: LayerConfig {
                        start_date_time_of_layer: since,
                        hand_off_time: since,
                        rotation: RotationInterval::new(RotationUnit::Day, 1),
                        restriction_times: RestrictionTimes::default(),
                        timezone: Some("UTC".to_string()),
                    },
                    layer_users: (1..)
                        .zip(rotation)
                        .map(|(order, person)| StoredScheduleLayerUser {
                            id: Uuid::new_v4().to_string(),
                            user_id: person.to_string(),
                            order,
                        })
                        .collect(),
                    holiday_calendar_id: None,
                }],
                ..OnCallScheduleRecord::default()
            })
            .await?;
        // It was made a while ago: the job that hands schedules over leaves one alone whose layers
        // changed just now.
        sqlx::query(
            r#"UPDATE "OnCallDutyPolicySchedule" SET "rosterRefreshDueAt" = NULL WHERE "_id" = $1"#,
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// `person` is away until `until`: `cover` takes their pages, or nobody does.
    pub(crate) async fn away(
        &self,
        person: Uuid,
        cover: Option<Uuid>,
        until: DateTime<Utc>,
    ) -> TestResult {
        self.away_from(None, person, cover, until).await
    }

    /// The same for what `policy` pages only, or for every policy.
    pub(crate) async fn away_from(
        &self,
        policy: Option<Uuid>,
        person: Uuid,
        cover: Option<Uuid>,
        until: DateTime<Utc>,
    ) -> TestResult {
        self.add_override(UserOverrideRecord {
            override_user_id: person.to_string(),
            route_alerts_to_user_id: cover.map(|cover| cover.to_string()),
            on_call_duty_policy_id: policy.map(|policy| policy.to_string()),
            on_call_duty_policy_schedule_id: None,
            starts_at: Utc::now() - Duration::hours(1),
            ends_at: until,
            cover_is_no_member: false,
        })
        .await
    }

    /// The same for their shifts in `schedule` only, whichever policy pages it.
    pub(crate) async fn away_in(
        &self,
        schedule: Uuid,
        person: Uuid,
        cover: Option<Uuid>,
        until: DateTime<Utc>,
    ) -> TestResult {
        self.add_override(UserOverrideRecord {
            override_user_id: person.to_string(),
            route_alerts_to_user_id: cover.map(|cover| cover.to_string()),
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: Some(schedule.to_string()),
            starts_at: Utc::now() - Duration::hours(1),
            ends_at: until,
            cover_is_no_member: false,
        })
        .await
    }

    async fn add_override(&self, record: UserOverrideRecord) -> TestResult {
        self.store
            .upsert_override(StoredUserOverride {
                id: Uuid::new_v4().to_string(),
                project_id: PROJECT.to_string(),
                record,
            })
            .await?;
        Ok(())
    }

    /// The state the server's requests run on. Whoever is a member is an owner of the project.
    pub(crate) fn state(&self) -> Arc<IncidentsDomainState> {
        let members = Arc::new(InMemoryAuthResolver::new(SECRET));
        members.add_project(ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        for (person, ..) in PEOPLE.into_iter().filter(|(person, ..)| *person != EVE) {
            members.set_user_global_permissions(
                person.to_string(),
                UserGlobalAccessPermission {
                    project_ids: vec![PROJECT.to_string()],
                    global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
                },
            );
            members.set_user_tenant_permissions(
                person.to_string(),
                PROJECT.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow("ProjectOwner")],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
        }
        let state = IncidentsDomainState::new(
            members,
            Arc::new(PgIncidentsStore::new(self.pool.clone())),
            Arc::clone(&self.store),
            Arc::new(ReferenceAiDraftProvider),
            Arc::new(ReferenceTranscriptProvider::default()),
            Arc::clone(&self.live) as Arc<dyn NotificationDispatcher>,
            SECRET,
            Arc::new(SystemClock),
            IncidentsSharedParts {
                cache: Arc::clone(&self.cache) as Arc<dyn CacheBackend>,
                ..IncidentsSharedParts::in_process()
            },
        );
        state.set_record_service(Arc::clone(&self.service));
        if let Some(teller) = self.schedule_change_teller.get() {
            state.set_schedule_change_teller(Arc::clone(teller));
        }
        state
    }

    /// Has whoever changes who is on call tell the people of it at once, as the server does,
    /// through what the jobs of `workers` tell them.
    pub(crate) fn tell_schedule_changes(&self, workers: &ExecutorDeps) {
        let teller = self.schedule_change_teller.get_or_init(|| {
            Arc::new(ScheduleChangeTeller::new(
                self.pool.clone(),
                UserNotificationService::from_executor_deps(workers),
                Semaphore::in_process(),
                PolicyChannels::from_executor_deps(workers),
            ))
        });
        self.schedule_changes.fill(Arc::clone(teller));
    }

    /// What the server answers `person`, signed in, who asks for `path`.
    pub(crate) async fn request(
        &self,
        person: Uuid,
        method: Method,
        path: &str,
    ) -> TestResult<Value> {
        match self.send(person, method, path, None).await? {
            (StatusCode::OK, answer) => Ok(answer),
            (status, answer) => Err(format!("{path}: {status} {answer}").into()),
        }
    }

    /// What the server answers `person`, signed in, who sends `body` to `path`, and its status.
    pub(crate) async fn send(
        &self,
        person: Uuid,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> TestResult<(StatusCode, Value)> {
        self.send_to(self.state(), person, method, path, body).await
    }

    /// The same of a server that goes on: it knows what it was asked before.
    pub(crate) async fn send_to(
        &self,
        server: Arc<IncidentsDomainState>,
        person: Uuid,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let token = InMemoryAuthResolver::new(SECRET).sign_user_jwt(&UserSessionClaims {
            user_id: person.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJECT.to_string())
            .header("authorization", format!("Bearer {token}"));
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?,
            None => request.body(Body::empty())?,
        };
        let answer = ou_domain_incidents::build_router(server)
            .oneshot(request)
            .await?;
        let status = answer.status();
        let body = to_bytes(answer.into_body(), usize::MAX).await?;
        let answer = serde_json::from_slice(&body)
            .map_err(|_| format!("{path}: {status} {}", String::from_utf8_lossy(&body)))?;
        Ok((status, answer))
    }

    /// The engine the server's requests page, pass on and answer with.
    pub(crate) fn engine(&self) -> EscalationEngine {
        EscalationEngine::new(
            Arc::clone(&self.store),
            Arc::clone(&self.pager) as Arc<dyn NotificationDispatcher>,
            Arc::new(SystemClock),
        )
        .with_cache(Arc::clone(&self.cache) as Arc<dyn CacheBackend>)
    }

    /// What the workers' jobs run on. Their emails are kept with those of the pages.
    pub(crate) fn workers(&self) -> ExecutorDeps {
        ExecutorDeps::new(
            self.pool.clone(),
            Arc::clone(&self.service),
            Arc::clone(&self.cache) as Arc<dyn CacheBackend>,
        )
        .with_mail_service(mail_service(&self.service, &self.mail))
        .with_workspace_messaging(Arc::new(self.chats.clone()))
    }

    /// What the emails to `person` ("ada") say, as HTML.
    pub(crate) fn letters_to(&self, person: &str) -> Vec<String> {
        let sent = self.mail.sent.lock();
        let theirs = sent
            .iter()
            .filter(|mail| mail.to.split('@').next() == Some(person));
        theirs.map(|mail| mail.html.clone()).collect()
    }

    /// Has each of `people` emailed at once when a policy pages them from now on, and when it no
    /// longer does.
    pub(crate) async fn hear_of_policies(&self, people: &[Uuid]) -> TestResult {
        for person in people {
            let settings = format!(
                r#"INSERT INTO "UserNotificationEmailRollupSetting" ("version", "projectId", "userId", "isEnabled")
                   VALUES (1, '{PROJECT}', '{person}', false);
                   INSERT INTO "UserNotificationSetting" ("version", "projectId", "userId", "eventType", "alertByEmail")
                   VALUES (1, '{PROJECT}', '{person}', 'When user is added to on-call policy', true),
                          (1, '{PROJECT}', '{person}', 'When user is removed from on-call policy', true);"#
            );
            run_sql(&self.pool, settings).await?;
        }
        Ok(())
    }

    /// Runs what people are owed once, as the workers do: why somebody could not be told.
    pub(crate) async fn run_owed(&self) -> TestResult<Vec<String>> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_incidents::register_executors(&mut registry, &self.workers());
        Ok(run_owed_notices(&registry, &self.pool).await?)
    }

    /// Runs the jobs that wait to tell people which policies page them, and what those queue, as
    /// the workers do: whom they emailed what.
    pub(crate) async fn told_of_policies(&self) -> TestResult<Vec<(String, String)>> {
        self.told_by_policy_jobs(true).await
    }

    /// The same, but for what nobody is told yet, because it may no longer be so in a moment.
    pub(crate) async fn told_of_policies_at_once(&self) -> TestResult<Vec<(String, String)>> {
        self.told_by_policy_jobs(false).await
    }

    async fn told_by_policy_jobs(&self, with_later: bool) -> TestResult<Vec<(String, String)>> {
        let mut registry = DomainExecutorRegistry::ported_only();
        ou_domain_incidents::register_executors(&mut registry, &self.workers());
        let before = self.mail.sent().len();
        loop {
            let waiting: Vec<Value> = sqlx::query_scalar(
                r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' LIKE 'OnCallDutyPolicy:Tell%'
                     AND ($1 OR "available_at" <= NOW())
                   RETURNING "payload""#,
            )
            .bind(with_later)
            .fetch_all(&self.pool)
            .await?;
            if waiting.is_empty() {
                break;
            }
            for payload in waiting {
                let job = registry
                    .extra_jobs()
                    .iter()
                    .copied()
                    .find(|job| payload.get("jobName") == Some(&json!(job.name)))
                    .ok_or("no such job")?;
                assert!(registry.runs(job));
                let context =
                    WorkerJobContext::new(job.name, job.queue, payload, JobDeadline::none());
                registry.resolve(job).execute(job, &context).await?;
            }
        }
        // A policy's channels are told behind the job.
        on_their_way::finish().await;
        let mut sent = self.mail.sent().split_off(before);
        sent.sort();
        Ok(sent)
    }

    /// An on-call rule of the project: it pages `policies` about `kind`'s records of `severity`.
    pub(crate) async fn on_call_rule(
        &self,
        kind: Kind,
        name: &str,
        when_to_page: &str,
        severity: Severity,
        policies: &[Uuid],
    ) -> TestResult<Uuid> {
        let rule = Uuid::new_v4();
        let table = kind.table();
        let (rule_column, severity_table) = (
            format!("{}{}OnCallRuleId", table[..1].to_lowercase(), &table[1..]),
            if kind.is_of_alerts() {
                "AlertSeverity"
            } else {
                "IncidentSeverity"
            },
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}OnCallRule" ("_id", "version", "projectId", "name", "isEnabled", "pageAs", "whenToPage")
               VALUES ($1, 1, $2, $3, true, 'Responders', $4)"#
        )))
        .bind(rule)
        .bind(PROJECT)
        .bind(name)
        .bind(when_to_page)
        .execute(&self.pool)
        .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}OnCallRule{severity_table}" ("{rule_column}", "{}") VALUES ($1, $2)"#,
            kind.severity_column()
        )))
        .bind(rule)
        .bind(kind.severity(severity))
        .execute(&self.pool)
        .await?;
        for policy in policies {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}OnCallRuleOnCallDutyPolicy" ("{rule_column}", "onCallDutyPolicyId") VALUES ($1, $2)"#
            )))
            .bind(rule)
            .bind(policy)
            .execute(&self.pool)
            .await?;
        }
        Ok(rule)
    }

    /// Creates a row of `table` as the server does for itself.
    pub(crate) async fn create_row(&self, table: &str, data: Value) -> TestResult<Uuid> {
        self.create_row_as(table, data, &InteractionProps::root())
            .await
    }

    /// Creates a row of `table` with `props`.
    pub(crate) async fn create_row_as(
        &self,
        table: &str,
        data: Value,
        props: &InteractionProps,
    ) -> TestResult<Uuid> {
        let created = self
            .service
            .create(
                find_table(table).ok_or("no such table")?,
                object(data),
                props,
                Vec::new(),
            )
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        Ok(Uuid::parse_str(id.ok_or("the row has no ID")?)?)
    }

    /// Starts `policy` about the record, as `props` asks (Execute On-Call Policy). Its run.
    pub(crate) async fn start_policy(
        &self,
        kind: Kind,
        record: Uuid,
        policy: Uuid,
        props: &InteractionProps,
    ) -> TestResult<Uuid> {
        let run = json!({
            "projectId": PROJECT,
            "onCallDutyPolicyId": policy,
            kind.triggered_by(): record,
            "userNotificationEventType": kind.event_type(),
        });
        self.create_row_as("OnCallDutyPolicyExecutionLog", run, props)
            .await
    }

    /// Opens a record of `severity` that names `policies`.
    pub(crate) async fn open(
        &self,
        kind: Kind,
        severity: Severity,
        policies: &[Uuid],
    ) -> TestResult<Uuid> {
        self.create_row(
            kind.table(),
            json!({
                "projectId": PROJECT,
                "title": "Checkout down",
                kind.severity_column(): kind.severity(severity),
                "onCallDutyPolicies": policies_json(policies),
            }),
        )
        .await
    }

    /// Opens an incident or an alert of `severity` about `site`.
    pub(crate) async fn open_at(
        &self,
        kind: Kind,
        severity: Severity,
        site: Site,
    ) -> TestResult<Uuid> {
        let mut record = json!({
            "projectId": PROJECT,
            "title": "Checkout down",
            kind.severity_column(): kind.severity(severity),
            "kubernetesClusters": [{ "_id": site.cluster }],
        });
        if kind.is_of_alerts() {
            record["monitorId"] = json!(site.monitor);
        } else {
            record["monitors"] = json!([{ "_id": site.monitor }]);
        }
        self.create_row(kind.table(), record).await
    }

    /// A monitor of the project.
    pub(crate) async fn monitor(&self) -> TestResult<Uuid> {
        let (monitor, status) = (Uuid::new_v4(), Uuid::new_v4());
        run_sql(
            &self.pool,
            format!(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
                   VALUES ('{status}', 1, '{PROJECT}', 'Offline', 'offline', '#dc2626', 2, false, true);
                   INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
                   VALUES ('{monitor}', 1, '{PROJECT}', 'Checkout API', 'checkout-api', 'Website', '{status}');"#
            ),
        )
        .await?;
        Ok(monitor)
    }

    /// Lets OneUptime AI fix what breaks in the project, and answers where it can.
    pub(crate) async fn site(&self) -> TestResult<Site> {
        Ok(Site {
            monitor: self.monitor().await?,
            cluster: let_ai_fix(&self.pool, PROJECT).await?,
        })
    }

    /// A run of `policy` about the record that OneUptime AI holds for ten minutes.
    pub(crate) async fn hold(&self, kind: Kind, record: Uuid, policy: Uuid) -> TestResult {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("version", "projectId", "onCallDutyPolicyId",
                   "{}", "status", "statusMessage", "userNotificationEventType", "pagingStartsAt",
                   "aiHoldOutcome", "lastExecutedEscalationRuleOrder", "onCallPolicyExecutionRepeatCount")
               VALUES (1, $1, $2, $3, 'Waiting', 'Waiting for OneUptime AI.', $4,
                   now() + interval '10 minutes', 'Holding', 0, 1)"#,
            kind.triggered_by()
        )))
        .bind(PROJECT)
        .bind(policy)
        .bind(record)
        .bind(kind.event_type())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Opens an episode of `records`, incidents or alerts, that names `policies`.
    pub(crate) async fn open_episode_of(
        &self,
        member: Kind,
        records: &[Uuid],
        policies: &[Uuid],
    ) -> TestResult<Uuid> {
        let (table, record_column) = member.membership();
        let kind = member.episode();
        let episode = self.open(kind, Severity::Critical, policies).await?;
        let (_, episode_column, _) = kind.state_timeline();
        for record in records {
            let row = json!({
                "projectId": PROJECT,
                episode_column: episode,
                record_column: record,
            });
            self.create_row(table, row).await?;
        }
        Ok(episode)
    }

    /// The state the record is in.
    pub(crate) async fn state_of(&self, kind: Kind, record: Uuid) -> TestResult<Option<Uuid>> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{}" FROM "{}" WHERE "_id" = $1"#,
            kind.state_column(),
            kind.table()
        )))
        .bind(record)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whom each move of the record to `state` is credited to.
    pub(crate) async fn moved_by(
        &self,
        kind: Kind,
        record: Uuid,
        state: State,
    ) -> TestResult<Vec<Option<Uuid>>> {
        let (table, record_column, state_column) = kind.state_timeline();
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "createdByUserId" FROM "{table}"
               WHERE "{record_column}" = $1 AND "{state_column}" = $2 AND "deletedAt" IS NULL"#
        )))
        .bind(record)
        .bind(kind.state(state))
        .fetch_all(&self.pool)
        .await?)
    }

    /// The first notification that went to `person` about the record.
    pub(crate) async fn notification_of(
        &self,
        kind: Kind,
        record: Uuid,
        person: Uuid,
    ) -> TestResult<Uuid> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "UserOnCallLogTimeline"
               WHERE "{}" = $1 AND "userId" = $2 ORDER BY "createdAt" LIMIT 1"#,
            kind.triggered_by()
        )))
        .bind(record)
        .bind(person)
        .fetch_one(&self.pool)
        .await?)
    }

    /// `notification` went out on a custom channel, whose link for `action` is pressed.
    pub(crate) async fn press_in_custom_channel(
        &self,
        notification: Uuid,
        action: &str,
    ) -> TestResult<CustomChannelActionAnswer> {
        sqlx::query(
            r#"WITH channel AS (
                   INSERT INTO "CustomNotificationChannel" ("version", "name", "webhookUrl", "secret")
                   VALUES (1, 'Pager', 'https://pager.example.com/hook', 'secret') RETURNING "_id")
               UPDATE "UserOnCallLogTimeline"
               SET "customNotificationChannelId" = (SELECT "_id" FROM channel)
               WHERE "_id" = $1"#,
        )
        .bind(notification)
        .execute(&self.pool)
        .await?;
        let token = ou_crypto::sign_hs256_jwt(
            &json!({
                "purpose": CUSTOM_CHANNEL_ACTION_TOKEN_PURPOSE,
                "notification": notification,
                "exp": Utc::now().timestamp() + 3600,
            }),
            SECRET,
        )?;
        let id = notification.to_string();
        Ok(act(&self.state(), &id, action, Some(&token)).await?)
    }

    /// Moves the record to `state`, as a request with `props` does.
    pub(crate) async fn move_to(
        &self,
        kind: Kind,
        record: Uuid,
        state: State,
        props: &InteractionProps,
    ) -> TestResult {
        let (table, record_column, state_column) = kind.state_timeline();
        let change = json!({
            "projectId": PROJECT,
            record_column: record,
            state_column: kind.state(state),
        });
        self.create_row_as(table, change, props).await?;
        Ok(())
    }

    /// Changes a row of `table`.
    pub(crate) async fn change(&self, table: &str, id: Uuid, data: Value) -> TestResult {
        self.service
            .update_one_by_id(
                find_table(table).ok_or("no such table")?,
                id,
                object(data),
                None,
                &InteractionProps::root(),
            )
            .await?;
        Ok(())
    }

    /// Deletes a row of `table`.
    pub(crate) async fn delete(&self, table: &str, id: Uuid) -> TestResult {
        self.service
            .delete_one_by_id(
                find_table(table).ok_or("no such table")?,
                id,
                false,
                &InteractionProps::root(),
            )
            .await?;
        Ok(())
    }

    /// The runs of the record, the first written first.
    pub(crate) async fn runs(&self, kind: Kind, record: Uuid) -> TestResult<Vec<Run>> {
        let rows: Vec<(Uuid, String, String, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT run."_id", COALESCE(policy."name", ''), run."status",
                          COALESCE(run."statusMessage", '')
                   FROM "OnCallDutyPolicyExecutionLog" run
                   LEFT JOIN "OnCallDutyPolicy" policy ON policy."_id" = run."onCallDutyPolicyId"
                   WHERE run."{}" = $1 AND run."deletedAt" IS NULL
                   ORDER BY run."createdAt", policy."name""#,
                kind.triggered_by()
            )))
            .bind(record)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, policy, status, message)| Run {
                id,
                policy,
                status,
                message,
            })
            .collect())
    }

    /// The lines of the record's runs: what each did about each of its targets, in the order
    /// they were written.
    pub(crate) async fn lines(&self, kind: Kind, record: Uuid) -> TestResult<Vec<Line>> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT policy."name" AS policy, level."name" AS level,
                      split_part(person."name", ' ', 1) AS person, line."status",
                      COALESCE(line."statusMessage", '') AS message, team."name" AS team,
                      schedule."name" AS schedule, line."isNextInRotation" AS is_next,
                      split_part(covered."name", ' ', 1) AS covering_for
               FROM "OnCallDutyPolicyExecutionLogTimeline" line
               LEFT JOIN "OnCallDutyPolicy" policy ON policy."_id" = line."onCallDutyPolicyId"
               LEFT JOIN "OnCallDutyPolicyEscalationRule" level ON level."_id" = line."onCallDutyPolicyEscalationRuleId"
               LEFT JOIN "User" person ON person."_id" = line."alertSentToUserId"
               LEFT JOIN "User" covered ON covered."_id" = line."overridedByUserId"
               LEFT JOIN "Team" team ON team."_id" = line."userBelongsToTeamId"
               LEFT JOIN "OnCallDutyPolicySchedule" schedule ON schedule."_id" = line."onCallDutyScheduleId"
               WHERE line."{}" = $1 AND line."deletedAt" IS NULL
               ORDER BY line."createdAt""#,
            kind.triggered_by()
        )))
        .bind(record)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(Line {
                    policy: row.try_get("policy")?,
                    level: row.try_get("level")?,
                    person: row.try_get("person")?,
                    status: row.try_get("status")?,
                    message: row.try_get("message")?,
                    team: row.try_get("team")?,
                    schedule: row.try_get("schedule")?,
                    is_next: row.try_get("is_next")?,
                    covering_for: row.try_get("covering_for")?,
                })
            })
            .collect()
    }

    /// The pages of the people the record's runs paged, by name.
    pub(crate) async fn pages(&self, kind: Kind, record: Uuid) -> TestResult<Vec<Page>> {
        let rows: Vec<(String, String, String, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT split_part(person."name", ' ', 1), page."status",
                          COALESCE(page."statusMessage", ''),
                          COALESCE(split_part(answered."name", ' ', 1),
                              CASE WHEN page."acknowledgedAt" IS NOT NULL THEN '?' END)
                   FROM "UserOnCallLog" page
                   JOIN "User" person ON person."_id" = page."userId"
                   LEFT JOIN "User" answered ON answered."_id" = page."acknowledgedByUserId"
                   WHERE page."{}" = $1 AND page."deletedAt" IS NULL
                   ORDER BY person."name", page."createdAt""#,
                kind.triggered_by()
            )))
            .bind(record)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(person, status, message, answered_by)| Page {
                person,
                status,
                message,
                answered_by,
            })
            .collect())
    }

    /// Every notification that was sent about the record, the first sent first, but for those of
    /// whoever escalated their page.
    pub(crate) async fn notified(&self, kind: Kind, record: Uuid) -> TestResult<Vec<Notified>> {
        let rows: Vec<(String, String, DateTime<Utc>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT person."name", COALESCE(policy."name", ''), sent."createdAt"
                   FROM "UserOnCallLogTimeline" sent
                   JOIN "OnCallDutyPolicyExecutionLog" run ON run."_id" = sent."onCallDutyPolicyExecutionLogId"
                   JOIN "User" person ON person."_id" = sent."userId"
                   LEFT JOIN "OnCallDutyPolicy" policy ON policy."_id" = run."onCallDutyPolicyId"
                   LEFT JOIN "UserOnCallLog" page ON page."_id" = sent."userNotificationLogId"
                   WHERE run."{}" = $1 AND sent."status" IN ('Sent', 'Acknowledged')
                     AND page."status" IS DISTINCT FROM 'Passed On'
                   ORDER BY sent."createdAt", person."name""#,
                kind.triggered_by()
            )))
            .bind(record)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(name, policy, at)| Notified {
                person: first_name(&name),
                policy,
                at,
            })
            .collect())
    }

    /// Whom the notifications about the record went to, the first sent first.
    pub(crate) async fn people_notified(
        &self,
        kind: Kind,
        record: Uuid,
    ) -> TestResult<Vec<String>> {
        Ok(self
            .notified(kind, record)
            .await?
            .into_iter()
            .map(|sent| sent.person)
            .collect())
    }

    /// Waits until notifications about the record went to as many people, and answers whom.
    pub(crate) async fn wait_for_people(
        &self,
        kind: Kind,
        record: Uuid,
        count: usize,
    ) -> TestResult<Vec<String>> {
        let deadline = tokio::time::Instant::now() + SOON;
        loop {
            let people = self.people_notified(kind, record).await?;
            if people.len() >= count {
                return Ok(people);
            }
            if tokio::time::Instant::now() > deadline {
                let runs = self.runs(kind, record).await?;
                return Err(format!(
                    "{people:?} were notified about the {kind:?}, not {count} people: {runs:?}"
                )
                .into());
            }
            tokio::time::sleep(StdDuration::from_millis(25)).await;
        }
    }

    /// Keeps the pages as they are now, for [`Self::pages_again`].
    pub(crate) async fn keep_pages(&self) -> TestResult {
        let keep = PAGES
            .map(|table| format!(r#"CREATE TABLE "{table} before" AS TABLE "{table}";"#))
            .concat();
        run_sql(&self.pool, keep).await
    }

    /// The pages are again as they were when they were kept, and nothing is cached: a test that
    /// tries many times what comes after a page opens its record only once.
    pub(crate) async fn pages_again(&self) -> TestResult {
        let forget = PAGES
            .map(|table| format!(r#"DELETE FROM "{table}";"#))
            .concat();
        let back = PAGES
            .map(|table| format!(r#"INSERT INTO "{table}" TABLE "{table} before";"#))
            .concat();
        run_sql(&self.pool, forget + &back).await?;
        // A page whose try failed waits for the next one, as the cache has it.
        for key in self.cache.keys_starting_with("").await? {
            self.cache.delete(&key).await?;
        }
        Ok(())
    }

    /// Waits for what the server does behind a request to be over: nothing more is sent.
    pub(crate) async fn settle(&self) {
        let mut sent = None;
        loop {
            on_their_way::finish().await;
            let now = Some(self.mail.sent.lock().len());
            if now == sent {
                return;
            }
            sent = now;
            tokio::time::sleep(StdDuration::from_millis(400)).await;
        }
    }

    /// Waits until the levels under way paged whom they name, as they do in the minutes a test
    /// skips: a job of a later minute takes a level still under way for one whose server died,
    /// and goes on with that one first.
    pub(crate) async fn levels_paged(&self) -> TestResult {
        let deadline = tokio::time::Instant::now() + SOON;
        loop {
            let runs: Vec<(Uuid, String, Option<String>, bool)> = sqlx::query_as(
                r#"SELECT "_id", "status", "statusMessage", "lastExecutedEscalationRuleId" IS NULL
                   FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "status" IN ('Scheduled', 'Started', 'Executing')"#,
            )
            .fetch_all(&self.pool)
            .await?;
            // Asked after the runs were read: a run without a level is one whose first level has
            // yet to begin, as long as somebody works on it.
            let is_somebody_at_work = on_their_way::left() > 0;
            let mut under_way = Vec::new();
            for (run, status, message, is_without_level) in runs {
                let message = message.unwrap_or_default();
                if status != "Executing"
                    || (is_without_level && is_somebody_at_work)
                    || message.starts_with(PAGING_LEVEL_MESSAGE_START)
                    || level_in_flight(self.cache.as_ref(), &run.to_string())
                        .await
                        .is_some()
                {
                    under_way.push((run, status, message));
                }
            }
            if under_way.is_empty() {
                return Ok(());
            }
            if tokio::time::Instant::now() > deadline {
                return Err(format!("these levels are still under way: {under_way:?}").into());
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    }

    /// Runs the job that pages overdue runs, as if `minutes` had passed, until its pages are
    /// sent.
    pub(crate) async fn run_job(&self, minutes: i64) -> TestResult {
        self.run_job_at(Utc::now() + Duration::minutes(minutes))
            .await
    }

    /// Runs the job that pages overdue runs, as if it were `at`, until its pages are sent.
    pub(crate) async fn run_job_at(&self, at: DateTime<Utc>) -> TestResult {
        self.run_job_until(at, &|| false).await?;
        on_their_way::finish().await;
        Ok(())
    }

    /// Runs the job that pages overdue runs, as if it were `at`, until `has_passed`: its time ran
    /// out.
    pub(crate) async fn run_job_until(
        &self,
        at: DateTime<Utc>,
        has_passed: &(dyn Fn() -> bool + Send + Sync),
    ) -> TestResult {
        if at > Utc::now() + Duration::minutes(1) {
            self.levels_paged().await?;
        }
        self.run_job_whatever_is_under_way(at, has_passed).await
    }

    /// The same, also while a level is under way whose job could not finish it.
    pub(crate) async fn run_job_whatever_is_under_way(
        &self,
        at: DateTime<Utc>,
        has_passed: &(dyn Fn() -> bool + Send + Sync),
    ) -> TestResult {
        execute_pending_runs(
            ExecutePendingDeps {
                pool: &self.pool,
                cache: self.cache.as_ref(),
                oncall_store: Arc::clone(&self.store),
                dispatcher: Arc::clone(&self.pager) as Arc<dyn NotificationDispatcher>,
                run_message_config: &self.run_messages,
            },
            at,
            has_passed,
        )
        .await?;
        Ok(())
    }

    /// Runs the job that pages again about what was acknowledged and is not resolved, as if
    /// `minutes` had passed, until its pages are sent.
    pub(crate) async fn page_again_job(&self, minutes: i64) -> TestResult<PageAgainTickReport> {
        let report = page_again_after_ack_timeout(
            PageAgainDeps {
                pool: &self.pool,
                cache: self.cache.as_ref(),
                oncall_store: Arc::clone(&self.store),
                dispatcher: Arc::clone(&self.pager) as Arc<dyn NotificationDispatcher>,
                run_message_config: &self.run_messages,
            },
            Utc::now() + Duration::minutes(minutes),
            &|| false,
        )
        .await?;
        on_their_way::finish().await;
        Ok(report)
    }

    /// Runs the job that sends people the later notifications of their pages, as if `minutes`
    /// had passed, until they are sent.
    pub(crate) async fn person_page_job(&self, minutes: i64) -> TestResult {
        self.start_person_page_job(minutes).await?;
        on_their_way::finish().await;
        Ok(())
    }

    /// Runs the job that sends people the later notifications of their pages, as if `minutes`
    /// had passed.
    pub(crate) async fn start_person_page_job(&self, minutes: i64) -> TestResult {
        if minutes > 1 {
            self.levels_paged().await?;
        }
        execute_pending_user_on_call_logs(
            UserOnCallPendingDeps {
                pool: &self.pool,
                service: &self.service,
                cache: self.cache.as_ref(),
                dispatcher: &self.live,
            },
            Utc::now() + Duration::minutes(minutes),
            &|| false,
        )
        .await?;
        Ok(())
    }

    /// The entries of the on-call policies in the record's feed, the oldest first.
    pub(crate) async fn feed(&self, kind: Kind, record: Uuid) -> TestResult<Vec<String>> {
        let table = kind.table();
        let column = format!("{}{}Id", table[..1].to_lowercase(), &table[1..]);
        let event = format!("{}{}FeedEventType", table[..1].to_lowercase(), &table[1..]);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "feedInfoInMarkdown" FROM "{table}Feed"
               WHERE "{column}" = $1 AND "{event}" IN ('OnCallPolicy', 'OnCallNotification')
               ORDER BY "postedAt", "createdAt", "_id""#
        )))
        .bind(record)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// A list of on-call policies as the Dashboard and the API send it.
pub(crate) fn policies_json(policies: &[Uuid]) -> Value {
    policies.iter().map(|id| json!({ "_id": id })).collect()
}

/// `person` with `permissions` in the project, as a request of theirs acts.
pub(crate) fn member(person: Uuid, permissions: &[&str]) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(PROJECT.to_string()),
        user_id: Some(person.to_string()),
        user_tenant_access_permission: HashMap::from([(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|permission| UserPermission::allow(*permission))
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
        )]),
        ..InteractionProps::default()
    }
}

/// A request of `person`, signed in as an owner of the project.
pub(crate) fn signed_in(person: Uuid) -> InteractionProps {
    member(person, &["ProjectOwner"])
}

/// A request of an API key of the project that may do everything.
pub(crate) fn api_key() -> InteractionProps {
    InteractionProps {
        user_type: UserType::Api,
        user_id: None,
        api_key_id: Some(Uuid::new_v4().to_string()),
        api_key_name: Some("Deploys".to_string()),
        ..member(ADA, &["ProjectOwner"])
    }
}

/// A step of a workflow of the project.
pub(crate) fn workflow() -> InteractionProps {
    InteractionProps {
        user_type: UserType::Workflow,
        user_id: None,
        workflow_id: Some(Uuid::new_v4().to_string()),
        ..signed_in(ADA)
    }
}

/// What a feed entry says, without where its links lead.
pub(crate) fn without_links(markdown: &str) -> String {
    let mut said = String::new();
    let mut rest = markdown;
    while let Some((before, link)) = rest.split_once('[') {
        let Some((name, after)) = link.split_once("](") else {
            break;
        };
        said.push_str(before);
        said.push_str(name);
        rest = after.split_once(')').map_or("", |(_, after)| after);
    }
    said + rest
}

fn first_name(name: &str) -> String {
    name.split(' ').next().unwrap_or_default().to_string()
}
