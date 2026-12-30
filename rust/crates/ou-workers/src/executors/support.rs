//! What the real executors share: the stores a job reads and writes through
//! ([`ExecutorDeps`]), and the few things every domain file does alike.
//!
//! A job reads PostgreSQL as Node's job reads it, with the SQL its service's
//! reads come to, and writes a record through [`PgService`], as Node writes
//! it through the record's service: the hooks registered on the service for
//! the record's table run around the write, as Node's service hooks do. A
//! write Node makes straight to the table (`getRepository().update`, a query
//! of its own) is made straight to the table here too.

use crate::consumers::accepted_batches::AcceptedBatchIngest;
use crate::cron::HandlerError;
use crate::executors::public_note_notices::PublicNoteApprovals;
use async_trait::async_trait;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::health_history::HealthCheck;
use ou_base_api::pg_auth::props_of_person_in_project;
use ou_blob::{BlobBackendConfig, BlobError, BlobStore};
use ou_cache::{
    AtomicCacheBackend, CacheBackend, LocalCacheBackend, PubSubBackend, ValkeyCacheBackend,
};
use ou_config::{js, EnvSource};
use ou_crypto::read_stored_value;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::milestones::ProjectMilestones;
use ou_db_pg::page_addresses::PageAddresses;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
#[cfg(any(test, feature = "testkit"))]
use ou_db_pg::workspace_messaging::NoopWorkspaceMessaging;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
#[cfg(any(test, feature = "testkit"))]
#[cfg(any(test, feature = "testkit"))]
use ou_db_pg::AccessChangeRelay;
use ou_db_pg::{DbError, InteractionProps, PgService};
use ou_notifications::email_service::MailService;
use ou_notifications::server_mail::ServerMail;
use ou_notifications::telegram_polling::TelegramPollingSettingsCache;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_schema_ir::PgTableDescriptor;
use ou_telemetry::otlp_codec::{OtlpLogsRequest, OtlpMetricsRequest};
use ou_telemetry::OwnChanges;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use uuid::Uuid;

/// How much a process remembers as claimed where no shared cache is set.
const LOCAL_CLAIMS: u64 = 100_000;

/// Where things are claimed when no cache is shared: in this process, the only one.
static PROCESS_CLAIMS: LazyLock<Arc<LocalCacheBackend>> =
    LazyLock::new(|| Arc::new(LocalCacheBackend::new(LOCAL_CLAIMS)));

/// Hook called by `RecordCreatedFollowUp` to evaluate on-call rules and start
/// real `OnCallDutyPolicyExecutionLog` runs for a newly created `Incident`,
/// `Alert`, `IncidentEpisode`, or `AlertEpisode` (#14413).
///
/// Kept as a trait in `ou-workers` so `ou-app` can wire `ou-domain-incidents`'s
/// `FollowUpPaging` without creating a circular crate edge.
#[async_trait]
pub trait RecordOnCallPolicyStarter: Send + Sync {
    /// Evaluates project on-call rules and starts executions for `(record_type, project_id, record_id)`,
    /// stamping `onCallPoliciesStartedAt` only after scheduling runs.
    async fn start_policies_for_record(
        &self,
        record_type: &str,
        project_id: Uuid,
        record_id: Uuid,
    ) -> Result<(), String>;

    /// Pages for a change of a record what the server that wrote the change did not get to.
    /// `change` is what that server queued with it.
    async fn page_for_change(&self, change: &serde_json::Value) -> Result<(), String>;

    /// Moves those of the alerts an incident was declared from that the server that declared it
    /// did not get to: their pages end where they are acknowledged. `alerts` is what that server
    /// queued.
    async fn go_on_with_declared_alerts(&self, alerts: &serde_json::Value) -> Result<(), String>;

    /// Whether the grouping rule that put an alert in its episode pages for the episode instead
    /// of each alert (`suppressAlertNotifications`): asked of an alert whose create ended before
    /// it said so. Starts what is left of an episode that was opened again for the alert, and one
    /// whose policies cannot be started does not page for it.
    async fn is_paged_by_episode(&self, project_id: Uuid, alert_id: Uuid) -> Result<bool, String>;

    /// Starts none of the policies of such an alert, and sees that its feed says so.
    async fn leave_paging_to_episode(&self, project_id: Uuid, alert_id: Uuid)
        -> Result<(), String>;

    /// Draws the chat messages of the runs that page about a record: they come after the message
    /// that says what the record is.
    async fn draw_runs_of_record(&self, record_type: &str, record_id: Uuid) -> Result<(), String>;

    /// Draws the chat message of one run, which could not be drawn when the run moved on. One that
    /// draws none has nothing to do.
    async fn draw_run(&self, _run_id: Uuid) -> Result<(), String> {
        Ok(())
    }
}

/// Which monitors an auto import rule's devices have from the template the rule uses: a change
/// that gives the rule another template moves them along.
///
/// Kept as a trait in `ou-workers` so `ou-app` can wire `ou-domain-core`'s rules without
/// creating a circular crate edge.
#[async_trait]
pub trait AutoImportRuleMonitors: Send + Sync + fmt::Debug {
    /// Their ids, whoever may see them.
    async fn of_rule(&self, project_id: Uuid, rule_id: Uuid) -> Result<Vec<Uuid>, String>;
}

/// Where `InstanceHealth:RecordFindings` reads what OneUptime Health finds:
/// one check of it, now - the evaluator the Admin Dashboard's page answers
/// from ([`PgInstallationHealthFindings`]), built with the server's settings.
/// Left out, the job records nothing: no check ran.
#[async_trait]
pub trait InstallationHealthSource: Send + Sync + fmt::Debug {
    /// Makes every check of OneUptime Health this release makes.
    async fn evaluate(&self) -> HealthCheck;

    /// Makes every check in detail, for the answer the Admin Dashboard is
    /// served while it is young (`storeInstallationHealthAnswer`): none from
    /// a source that keeps no detail, whose check is recorded alone.
    async fn evaluate_report(&self) -> Option<InstallationHealthReport> {
        None
    }
}

#[async_trait]
impl InstallationHealthSource for PgInstallationHealthFindings {
    async fn evaluate(&self) -> HealthCheck {
        HealthCheck::of_report(&self.evaluate_detailed().await)
    }

    async fn evaluate_report(&self) -> Option<InstallationHealthReport> {
        Some(self.evaluate_detailed().await)
    }
}

/// Hands telemetry a job read itself to the project's ingest, as a collector would have sent
/// it: a cloud connection's read of its cloud's metrics (Node's `CloudMetricsImporter`, which
/// the App gave the read as `OtelMetricsIngestService`), and an Azure connection's streamed
/// metrics and logs, read from its event hubs (Node's `AzureEventHubsIngestService`).
#[async_trait]
pub trait TelemetryImporter: Send + Sync + fmt::Debug {
    /// Ingests one OTLP/JSON metrics export (`{"resourceMetrics": [...]}`) of `project_id`,
    /// delivered by `source_id` (a cloud connection's id): the rows it stored.
    async fn import_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &serde_json::Value,
    ) -> Result<usize, String>;

    /// Ingests one OTLP/JSON logs export (`{"resourceLogs": [...]}`) of `project_id`, delivered
    /// by `source_id`: the rows it stored.
    async fn import_logs(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &serde_json::Value,
    ) -> Result<usize, String>;

    /// [`Self::import_metrics`] of an export that is decoded already, `bytes` long as JSON.
    async fn import_decoded_metrics(
        &self,
        _project_id: Uuid,
        _source_id: &str,
        _request: &OtlpMetricsRequest,
        _bytes: u64,
    ) -> Result<usize, String> {
        Err("this importer takes no decoded metrics".to_string())
    }

    /// [`Self::import_logs`] of an export that is decoded already, `bytes` long as JSON.
    async fn import_decoded_logs(
        &self,
        _project_id: Uuid,
        _source_id: &str,
        _request: &OtlpLogsRequest,
        _bytes: u64,
    ) -> Result<usize, String> {
        Err("this importer takes no decoded logs".to_string())
    }

    /// Whether `project_id` may take telemetry now, as every ingest path admits it: a project a
    /// master admin blocked may not, nor one pay-as-you-go billing refuses
    /// (`ProjectService.isProjectBlocked`, `PayAsYouGoBillingService.requirePayAsYouGo`).
    async fn admit(&self, project_id: Uuid) -> Result<bool, String>;
}

/// The stores and clients the real executors read and write through.
///
/// `service` is the server's own [`PgService`], with every record's hooks
/// registered on it, so a record a job writes is written as any other write
/// of it is. `cache` is the server's cache (Valkey, or its own process), and `pubsub` its
/// publisher; `None` where Node's `CACHE_GENERATIONS_PUBSUB_ENABLED` is off.
/// The server sets the rest with the `with_` builders; [`ExecutorDeps::new`]
/// leaves them as a server with no such store would have them, as tests do.
#[derive(Clone)]
#[non_exhaustive]
pub struct ExecutorDeps {
    /// The primary database.
    pub pool: PgPool,
    /// The records' service, hooks and all.
    pub service: Arc<PgService>,
    /// The server's cache: Valkey, or its own process where none is set up.
    pub cache: Arc<dyn CacheBackend>,
    /// The shared cache's publisher, where generations are announced.
    pub pubsub: Option<Arc<dyn PubSubBackend>>,
    /// The telemetry store, ClickHouse. The server always sets it.
    pub clickhouse: Option<ClickHouseClient>,
    /// The Valkey itself, for what only a Valkey can say: none on a server without one, whose
    /// jobs keep and claim what they need in `cache` and `claims`.
    pub valkey: Option<Arc<ValkeyCacheBackend>>,
    /// Where the name the product goes by comes from.
    pub branding: Arc<dyn BrandingSource>,
    /// The server's environment as the server read it, `config.env`
    /// included: what Node's jobs read from `process.env`.
    pub env: Arc<EnvSource>,
    /// Whether the server bills its projects (Node's `IsBillingEnabled`).
    pub billing_enabled: bool,
    /// Optional configured [`MailService`] shared by worker jobs that send
    /// emails (subscriber notifications, on-call paging, SLA breaches, capacity
    /// warnings, rollups). When `None`, [`Self::effective_mail_service`] builds
    /// a live `MailService` from `service`, `cache`, and `env`.
    pub mail_service: Option<Arc<MailService>>,
    /// Optional on-call policy starter used by `RecordCreatedFollowUp` to
    /// evaluate on-call rules and schedule real policy executions before
    /// `onCallPoliciesStartedAt` is stamped (#14413).
    pub on_call_policy_starter: Option<Arc<dyn RecordOnCallPolicyStarter>>,
    /// OneUptime Health's checks, which `InstanceHealth:RecordFindings`
    /// records; `None` where the server set none, and nothing is recorded.
    pub installation_health: Option<Arc<dyn InstallationHealthSource>>,
    /// Whether the Enterprise Edition runs (Node's `IsEnterpriseEdition`):
    /// the Admin Dashboard pages its plugins draw are opened from what master
    /// admins are told.
    pub is_enterprise_edition: bool,
    /// Which Enterprise features work now (Node's `EnterpriseEdition.isFeatureActive`): what
    /// asks before a page or a notification reaches a custom channel, and before OneUptime
    /// Health or the Outage Notifications speak of one. None where none is set, as on the
    /// Community Edition.
    pub enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// What posts to a record's Slack, Microsoft Teams and Mattermost channels: the server's
    /// workspace messaging relay, required by [`ExecutorDeps::for_server`].
    pub workspace_messaging: Arc<dyn WorkspaceMessaging>,
    /// What keeps the on-call user groups (Slack user groups, Microsoft Teams
    /// tags) in step: the server's, which keeps what it reads between runs;
    /// one made from these stores for each run where none is set.
    pub workspace_user_groups: Option<Arc<WorkspaceUserGroupSync>>,
    /// What posts messages as projects' bots, such as workspace summaries: the server's, which
    /// keeps the tokens it reads between runs; one made from these stores for each run where
    /// none is set.
    pub workspace_bot_posts: Option<WorkspaceBotPosts>,
    /// The server's approvals of public notes: they ask whoever a note waits for, tell whoever
    /// sent it how it was decided, and know whom it waits for, which a note saved from a chat
    /// message says. Where none is set, such a note says only that it has to be approved.
    pub public_note_approvals: Option<Arc<dyn PublicNoteApprovals>>,
    /// Where a job claims what only one server may do, once: the cache every server shares.
    /// Where none is set, the process's own.
    pub claims: Option<Arc<dyn AtomicCacheBackend>>,
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`): the
    /// collections and scans that connect OneUptime's own workers to a project's stores.
    /// Nothing where none is set, as on a self-hosted server.
    pub trial_gate: Arc<dyn TrialFeatureGate>,
    /// Where telemetry a job reads itself is ingested: the server's own metrics ingest, which
    /// the server sets. None where it set none: such a job reads nothing it cannot hand on.
    pub telemetry_importer: Option<Arc<dyn TelemetryImporter>>,
    /// What stores the batches a Node.js server had accepted and not yet stored, which the server
    /// sets where it has the Valkey they wait in.
    pub accepted_batches: Option<Arc<dyn AcceptedBatchIngest>>,
    /// Which monitors a project's auto import rule gave its devices: the server's rules, which
    /// the server sets. Where it set none, a change that moves them fails and says so.
    pub auto_import_rules: Option<Arc<dyn AutoImportRuleMonitors>>,
    /// Optional explicit [`BlobStore`] (e.g. injected in tests or server bootstrap). When
    /// `None`, [`Self::effective_blob_store`] resolves from `BLOB_STORE_BACKEND` /
    /// `BLOB_STORE_LOCAL_DIR` in [`Self::env`] if explicitly configured.
    pub blob_store: Option<BlobStore>,
    /// Per-server cache of `GlobalConfig` Telegram polling settings keyed on
    /// `notification-global-config-generation` so `Telegram:PollUpdates` (every
    /// 10 seconds) does not query PostgreSQL on every tick (#21289).
    pub telegram_polling_settings: Arc<TelegramPollingSettingsCache>,
    /// Shared activation milestone recorder (`#14805`, `#21824`) so worker-sent first pages
    /// capture `activation/...` analytics events just as request-triggered pages do.
    pub milestones: Arc<ProjectMilestones>,
    /// Says when the server stops: a run that takes long ends then, where the next one goes on.
    pub shutdown_begun: Option<tokio::sync::watch::Receiver<bool>>,
    /// Whether a push to a browser goes to any address, as to a push service that a test runs
    /// itself, and not only to those of the browsers' makers.
    #[cfg(any(test, feature = "testkit"))]
    pub pushes_browsers_anywhere: bool,
}

impl fmt::Debug for ExecutorDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The environment is left out: it holds the server's secrets.
        f.debug_struct("ExecutorDeps")
            .field("service", &self.service)
            .field("has_pubsub", &self.pubsub.is_some())
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_valkey", &self.valkey.is_some())
            .field("has_mail_service", &self.mail_service.is_some())
            .field(
                "has_on_call_policy_starter",
                &self.on_call_policy_starter.is_some(),
            )
            .field("installation_health", &self.installation_health)
            .field("workspace_messaging", &self.workspace_messaging)
            .field(
                "has_workspace_user_groups",
                &self.workspace_user_groups.is_some(),
            )
            .field(
                "has_workspace_bot_posts",
                &self.workspace_bot_posts.is_some(),
            )
            .field(
                "has_public_note_approvals",
                &self.public_note_approvals.is_some(),
            )
            .field("branding", &self.branding)
            .field("trial_gate", &self.trial_gate)
            .field("billing_enabled", &self.billing_enabled)
            .field("is_enterprise_edition", &self.is_enterprise_edition)
            .field("enterprise_features", &self.enterprise_features)
            .field("has_claims", &self.claims.is_some())
            .field("telemetry_importer", &self.telemetry_importer)
            .field("accepted_batches", &self.accepted_batches)
            .field("auto_import_rules", &self.auto_import_rules)
            .field("has_blob_store", &self.blob_store.is_some())
            .field("telegram_polling_settings", &self.telegram_polling_settings)
            .field("milestones", &self.milestones)
            .finish_non_exhaustive()
    }
}

impl ExecutorDeps {
    /// Builds production [`ExecutorDeps`] requiring the server's shared [`ProjectMilestones`]
    /// recorder (`#21824`) and [`WorkspaceMessaging`] engine (`#21828`) so worker jobs never
    /// silently drop activation analytics or workspace channel messages.
    pub fn for_server(
        pool: PgPool,
        service: Arc<PgService>,
        cache: Arc<dyn CacheBackend>,
        milestones: Arc<ProjectMilestones>,
        workspace_messaging: Arc<dyn WorkspaceMessaging>,
    ) -> Self {
        Self {
            pool,
            service,
            cache,
            pubsub: None,
            clickhouse: None,
            valkey: None,
            branding: Arc::new(OneUptimeBranding),
            env: Arc::new(EnvSource::default()),
            billing_enabled: false,
            mail_service: None,
            on_call_policy_starter: None,
            installation_health: None,
            is_enterprise_edition: false,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            workspace_messaging,
            workspace_user_groups: None,
            workspace_bot_posts: None,
            public_note_approvals: None,
            claims: None,
            trial_gate: Arc::new(NothingHeldBack),
            telemetry_importer: None,
            accepted_batches: None,
            auto_import_rules: None,
            blob_store: None,
            telegram_polling_settings: Arc::new(TelegramPollingSettingsCache::new()),
            milestones,
            shutdown_begun: None,
            #[cfg(any(test, feature = "testkit"))]
            pushes_browsers_anywhere: false,
        }
    }

    /// Test-only constructor with default analytics-free [`ProjectMilestones`] and
    /// [`NoopWorkspaceMessaging`]. Production code must call [`Self::for_server`] so omitting
    /// either dependency does not compile.
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(pool: PgPool, service: Arc<PgService>, cache: Arc<dyn CacheBackend>) -> Self {
        let milestones = service.milestones().unwrap_or_else(|| {
            Arc::new(ProjectMilestones::new(
                pool.clone(),
                AccessChangeRelay::new(),
                None,
            ))
        });
        Self::for_server(
            pool,
            service,
            cache,
            milestones,
            Arc::new(NoopWorkspaceMessaging),
        )
    }

    /// Overrides the [`ProjectMilestones`] recorder in tests.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_milestones(mut self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones = milestones;
        self
    }

    /// The same stores, using `blob_store` for object storage operations (such as
    /// deleting offloaded session replay chunks on GDPR erasure or retention cleanup).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_blob_store(mut self, blob_store: BlobStore) -> Self {
        self.blob_store = Some(blob_store);
        self
    }

    /// The same, with browsers whose push service a test runs itself.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_browsers_anywhere(mut self) -> Self {
        self.pushes_browsers_anywhere = true;
        self
    }

    /// The same, for a server that says with `begun` when it stops
    /// (`WorkerRuntime::shutdown_begun`).
    #[must_use]
    pub fn with_shutdown_signal(mut self, begun: tokio::sync::watch::Receiver<bool>) -> Self {
        self.shutdown_begun = Some(begun);
        self
    }

    /// Whether the server is stopping.
    pub fn is_stopping(&self) -> bool {
        (self.shutdown_begun.as_ref()).is_some_and(|begun| *begun.borrow())
    }

    /// Resolves the active [`BlobStore`]: uses [`Self::blob_store`] when wired
    /// explicitly, else initializes one from `BLOB_STORE_BACKEND` / `BLOB_STORE_LOCAL_DIR`
    /// in [`Self::env`] when explicitly configured. Returns `Ok(None)` when no blob
    /// store is configured.
    pub fn effective_blob_store(&self) -> Result<Option<BlobStore>, String> {
        if let Some(ref store) = self.blob_store {
            return Ok(Some(store.clone()));
        }
        let (config, is_explicit) = BlobBackendConfig::from_env_with_explicit(&self.env)
            .map_err(|err| format!("BlobStore configuration error: {err}"))?;
        if !is_explicit {
            return Ok(None);
        }
        BlobStore::from_config(&config)
            .map(Some)
            .map_err(|err| format!("BlobStore initialization error: {err}"))
    }

    /// The same stores, handing telemetry the jobs read themselves to `importer`.
    #[must_use]
    pub fn with_telemetry_importer(mut self, importer: Arc<dyn TelemetryImporter>) -> Self {
        self.telemetry_importer = Some(importer);
        self
    }

    /// The same stores, handing `ingest` what a Node.js server had accepted and not yet stored.
    #[must_use]
    pub fn with_accepted_batches(mut self, ingest: Arc<dyn AcceptedBatchIngest>) -> Self {
        self.accepted_batches = Some(ingest);
        self
    }

    /// The same stores, asking `rules` which monitors an auto import rule gave its devices.
    #[must_use]
    pub fn with_auto_import_rules(mut self, rules: Arc<dyn AutoImportRuleMonitors>) -> Self {
        self.auto_import_rules = Some(rules);
        self
    }

    /// The same stores, holding a trial without a card back as `gate` says.
    #[must_use]
    pub fn with_trial_gate(mut self, gate: Arc<dyn TrialFeatureGate>) -> Self {
        self.trial_gate = gate;
        self
    }

    /// A value a column keeps encrypted at rest, as its readers see it: read with the server's
    /// `ENCRYPTION_SECRET`, or the previous one while it is rotated, or as it is where it was
    /// stored before its column was kept encrypted. `None` when neither secret reads it.
    pub fn read_stored_value(&self, stored: &str) -> Option<String> {
        read_stored_value(
            stored,
            &self.env.encryption_secret_or_default(),
            self.env.previous_encryption_secret().as_deref(),
        )
    }

    /// The same stores, announcing cache generations through `pubsub`.
    #[must_use]
    pub fn with_pubsub(mut self, pubsub: Arc<dyn PubSubBackend>) -> Self {
        self.pubsub = Some(pubsub);
        self
    }

    /// The same stores, with the telemetry store `clickhouse`.
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// The same stores, with the shared `valkey` itself.
    #[must_use]
    pub fn with_valkey(mut self, valkey: Arc<ValkeyCacheBackend>) -> Self {
        self.valkey = Some(valkey);
        self
    }

    /// The same stores, with the product's name read from `branding`.
    #[must_use]
    pub fn with_branding(mut self, branding: Arc<dyn BrandingSource>) -> Self {
        self.branding = branding;
        self
    }

    /// The same stores, with the server's environment `env`.
    #[must_use]
    pub fn with_env(mut self, env: impl Into<Arc<EnvSource>>) -> Self {
        self.env = env.into();
        self
    }

    /// The same stores, on a server that bills its projects or not.
    #[must_use]
    pub fn with_billing_enabled(mut self, billing_enabled: bool) -> Self {
        self.billing_enabled = billing_enabled;
        self
    }

    /// The same stores, sending email through `mail_service`.
    #[must_use]
    pub fn with_mail_service(mut self, mail_service: Arc<MailService>) -> Self {
        self.mail_service = Some(mail_service);
        self
    }

    /// The same stores, starting on-call policies for newly created records via `starter`.
    #[must_use]
    pub fn with_on_call_policy_starter(
        mut self,
        starter: Arc<dyn RecordOnCallPolicyStarter>,
    ) -> Self {
        self.on_call_policy_starter = Some(starter);
        self
    }

    /// The same stores, recording OneUptime Health's checks from `source`.
    #[must_use]
    pub fn with_installation_health(mut self, source: Arc<dyn InstallationHealthSource>) -> Self {
        self.installation_health = Some(source);
        self
    }

    /// The same stores, on the Enterprise Edition or not.
    #[must_use]
    pub fn with_enterprise_edition(mut self, is_enterprise_edition: bool) -> Self {
        self.is_enterprise_edition = is_enterprise_edition;
        self
    }

    /// The same stores, asking `features` which Enterprise features work now.
    #[must_use]
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// The same stores, posting to workspace channels through `workspace_messaging`.
    #[must_use]
    pub fn with_workspace_messaging(
        mut self,
        workspace_messaging: Arc<dyn WorkspaceMessaging>,
    ) -> Self {
        self.workspace_messaging = workspace_messaging;
        self
    }

    /// The same stores, keeping the on-call user groups in step through
    /// `workspace_user_groups`.
    #[must_use]
    pub fn with_workspace_user_groups(
        mut self,
        workspace_user_groups: Arc<WorkspaceUserGroupSync>,
    ) -> Self {
        self.workspace_user_groups = Some(workspace_user_groups);
        self
    }

    /// The same stores, posting messages as projects' bots through `workspace_bot_posts`.
    #[must_use]
    pub fn with_workspace_bot_posts(mut self, workspace_bot_posts: WorkspaceBotPosts) -> Self {
        self.workspace_bot_posts = Some(workspace_bot_posts);
        self
    }

    /// The same stores, asking the approvers of public notes through `approvals`.
    #[must_use]
    pub fn with_public_note_approvals(mut self, approvals: Arc<dyn PublicNoteApprovals>) -> Self {
        self.public_note_approvals = Some(approvals);
        self
    }

    /// The same stores, claiming what only one server may do in `claims`.
    #[must_use]
    pub fn with_claims(mut self, claims: Arc<dyn AtomicCacheBackend>) -> Self {
        self.claims = Some(claims);
        self
    }

    /// Where what only one server may do is claimed.
    pub fn effective_claims(&self) -> Arc<dyn AtomicCacheBackend> {
        match &self.claims {
            Some(claims) => Arc::clone(claims),
            None => PROCESS_CLAIMS.clone(),
        }
    }

    /// Records what OneUptime itself changed; `None` without a ClickHouse to write it to.
    pub(crate) fn own_changes(&self) -> Option<OwnChanges> {
        let clickhouse = self.clickhouse.clone()?;
        let claims = self.effective_claims();
        Some(OwnChanges::new(self.pool.clone(), clickhouse, claims))
    }

    /// Returns the attached [`MailService`] or constructs one on demand from
    /// `self.service`, `self.cache`, `self.env`, and `self.billing_enabled`.
    pub fn effective_mail_service(&self) -> Arc<MailService> {
        if let Some(mail) = &self.mail_service {
            return Arc::clone(mail);
        }
        let home_url = self.public_base_url();
        let mail = ServerMail {
            service: Arc::clone(&self.service),
            env: &self.env,
            is_billing_enabled: self.billing_enabled,
            enterprise_features: Some(Arc::clone(&self.enterprise_features)),
            cache: Some(Arc::clone(&self.cache)),
            home_url: &home_url,
        };
        Arc::new(mail.build(&mut Vec::new()))
    }

    /// This server's address, without a slash at its end.
    pub fn public_base_url(&self) -> String {
        self.env.server_address()
    }

    /// Where this installation serves its status pages, as messages name them.
    pub fn page_addresses(&self) -> PageAddresses {
        let issues_certificates = self.env.issues_free_custom_domain_certificates();
        PageAddresses::new(&self.public_base_url(), issues_certificates)
    }
}

/// Where a job reads the name the product goes by: Node's
/// `EnterpriseEdition.getProductBranding().productName`, which
/// `ProductBrandingText` writes in place of OneUptime.
#[async_trait]
pub trait BrandingSource: Send + Sync + fmt::Debug {
    /// The product name the installation set, as it set it; `None` for
    /// OneUptime's own.
    async fn product_name(&self) -> Option<String>;
}

/// OneUptime's own branding: no product name of its own.
#[derive(Debug, Clone, Copy, Default)]
pub struct OneUptimeBranding;

#[async_trait]
impl BrandingSource for OneUptimeBranding {
    async fn product_name(&self) -> Option<String> {
        None
    }
}

/// The props of a job's reads and writes: Node's `{ isRoot: true }`.
pub fn root() -> InteractionProps {
    InteractionProps::root()
}

/// The table of `name`, as the schema has it.
pub fn table(name: &'static str) -> Result<&'static PgTableDescriptor, String> {
    ou_db_pg::find_table(name).ok_or_else(|| format!("the schema has no table {name}"))
}

/// Whether `person` may read the record `id` of the table `name` in `project`, by the check a
/// read of their own goes through: their roles in the project now, the resources those reach,
/// their blocks, and who may see a private record.
pub(crate) async fn may_read(
    deps: &ExecutorDeps,
    person: Uuid,
    name: &'static str,
    id: Uuid,
    project: Uuid,
) -> Result<bool, DbError> {
    let project = project.to_string();
    let props = props_of_person_in_project(&deps.pool, &person.to_string(), &project).await?;
    let query = Map::from_iter([
        ("_id".to_string(), json!(id.to_string())),
        ("projectId".to_string(), json!(project)),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let table = table(name).map_err(DbError::Database)?;
    let found = deps
        .service
        .find_by(table, query, Some(&select), None, 0, 1, &props, false)
        .await;
    match found {
        Ok(found) => Ok(!found.rows.is_empty()),
        Err(
            DbError::BadData(_)
            | DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::PaymentRequired(_),
        ) => Ok(false),
        Err(error) => Err(error),
    }
}

/// A run that failed with `err`, keeping the errors that caused it.
pub fn failed(err: impl std::error::Error + 'static) -> HandlerError {
    HandlerError::caused_by(&err)
}

/// What went wrong, in the error's own words (Node's `error.message`).
pub fn describe(err: impl fmt::Display) -> String {
    err.to_string()
}

/// `text`, or as much of it as `most` characters hold with the "…" that says there is more.
pub(crate) fn shortened(text: &str, most: usize) -> String {
    if js::utf16_len(text) <= most {
        text.to_owned()
    } else {
        format!("{}…", js::utf16_prefix(text, most.saturating_sub(1)))
    }
}

/// The channel generations are announced on (`CacheGenerations.PUBSUB_CHANNEL`).
pub const CACHE_GENERATIONS_CHANNEL: &str = "oneuptime:cache-generations:bump";

/// A new generation token, as `CacheGenerations.newToken` makes one: the time in
/// milliseconds in base 36, a dash and six random bytes in hex.
pub fn new_generation_token(now_ms: i64) -> String {
    let random = Uuid::new_v4();
    let hex: String = random.as_bytes()[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{}-{hex}", to_base36(now_ms))
}

/// `n.toString(36)` for a time in milliseconds (never negative).
fn to_base36(n: i64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut rest = u64::try_from(n).unwrap_or(0);
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[usize::try_from(rest % 36).unwrap_or(0)]);
        rest /= 36;
        if rest == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

/// Starts a new generation of each of `keys` (each once) in `namespace`, as
/// `CacheGenerations.bump` does: a new token kept in the shared cache for `ttl`
/// under Node's `GlobalCache` key (`<namespace>-<key>`), then announced on
/// [`CACHE_GENERATIONS_CHANNEL`]. Never fails, as in Node: a token the cache
/// does not take is logged and not announced, and an announcement is best effort.
pub async fn bump_cache_generations(
    deps: &ExecutorDeps,
    namespace: &str,
    description: &str,
    keys: &[String],
    ttl: Duration,
) {
    let mut started: Vec<&String> = Vec::new();
    for key in keys {
        if !started.contains(&key) {
            started.push(key);
        }
    }
    for key in started {
        let token = new_generation_token(chrono::Utc::now().timestamp_millis());
        let stored = deps
            .cache
            .set(&format!("{namespace}-{key}"), token.clone(), ttl)
            .await;
        if let Err(err) = stored {
            tracing::warn!(
                "Generations of {description}: Redis did not take a change, so it counts in this process only until Redis answers again: {err}"
            );
            continue;
        }
        if let Some(pubsub) = &deps.pubsub {
            let payload = serde_json::json!([namespace, key, token]).to_string();
            if let Err(err) = pubsub.publish(CACHE_GENERATIONS_CHANNEL, payload).await {
                tracing::debug!(
                    "CacheGenerations: Pub/Sub publish failed (polling fallback still applies): {err}"
                );
            }
        }
    }
}

/// Encodes a single session-replay `ou-blob` key segment identically to
/// `ou_ingest::session_replay::sanitize_session_replay_blob_segment`, keeping
/// standard IDs verbatim while safely hex-encoding empty, `.`, `..`, `_enc_*`,
/// `/`, `\`, or control-character segments.
pub fn sanitize_session_replay_blob_segment(segment: &str) -> String {
    let unsafe_segment = segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.starts_with("_enc_")
        || segment
            .bytes()
            .any(|b| matches!(b, b'/' | b'\\' | 0x00..=0x1f | 0x7f));
    if !unsafe_segment {
        return segment.to_string();
    }
    format!("_enc_{}", hex::encode(segment.as_bytes()))
}

/// Decodes a segment produced by [`sanitize_session_replay_blob_segment`] back
/// to the original identifier (returning the raw segment if it was not encoded
/// or cannot be decoded as UTF-8).
pub fn decode_session_replay_blob_segment(segment: &str) -> String {
    if let Some(hex_part) = segment.strip_prefix("_enc_") {
        if let Ok(bytes) = hex::decode(hex_part) {
            if let Ok(text) = String::from_utf8(bytes) {
                return text;
            }
        }
    }
    segment.to_string()
}

/// Returns the canonical `ou-blob` key prefix (`session-replay/{project}/{session}`)
/// under which a session's offloaded replay chunks are stored.
pub fn session_replay_session_blob_prefix(project_id: &str, session_id: &str) -> String {
    let project = sanitize_session_replay_blob_segment(project_id);
    let session = sanitize_session_replay_blob_segment(session_id);
    format!("session-replay/{project}/{session}")
}

/// Deletes every offloaded session replay chunk blob under
/// `session-replay/{projectId}/{sessionId}/...` for all `session_ids`.
///
/// Matches strictly on the `{prefix}/` boundary so neighbor session IDs
/// (e.g. `sess-1` vs `sess-10`) are never touched, ignores `BlobError::NotFound`
/// so retries are idempotent, and propagates real storage I/O failures so GDPR
/// erasure never reports `Completed` while PII blobs remain (#16364).
pub async fn delete_session_replay_blobs(
    blob_store: &BlobStore,
    project_id: &str,
    session_ids: &[String],
) -> Result<u64, String> {
    let mut deleted = 0_u64;
    for session_id in session_ids {
        if session_id.is_empty() {
            continue;
        }
        let prefix = session_replay_session_blob_prefix(project_id, session_id);
        deleted =
            deleted.saturating_add(delete_blobs_strictly_under_prefix(blob_store, &prefix).await?);

        // Also clean up any legacy pre-sanitization blobs when `session_id` needed
        // encoding (e.g. contained `/`), ignoring `InvalidKey` for traversal inputs.
        let legacy_prefix = format!("session-replay/{project_id}/{session_id}");
        if legacy_prefix != prefix {
            match delete_blobs_strictly_under_prefix(blob_store, &legacy_prefix).await {
                Ok(n) => deleted = deleted.saturating_add(n),
                Err(err) if err.contains("invalid blob key") => {}
                Err(err) => return Err(err),
            }
        }
    }
    Ok(deleted)
}

/// Deletes every file of the blob store under `prefix/`, and answers how many there were. A
/// name that only begins like `prefix` is another's, and one that is gone already is no error.
pub async fn delete_blobs_strictly_under_prefix(
    blob_store: &BlobStore,
    prefix: &str,
) -> Result<u64, String> {
    let metas = match blob_store.list_prefix(prefix).await {
        Ok(metas) => metas,
        Err(BlobError::NotFound(_)) => return Ok(0),
        Err(err) => return Err(format!("blob list failed for '{prefix}': {err}")),
    };
    let strict_prefix = format!("{prefix}/");
    let mut deleted = 0_u64;
    for meta in metas {
        if !meta.key.starts_with(&strict_prefix) {
            continue;
        }
        match blob_store.delete(&meta.key).await {
            Ok(()) => deleted = deleted.saturating_add(1),
            Err(BlobError::NotFound(_)) => {}
            Err(err) => {
                return Err(format!("blob delete failed for key '{}': {err}", meta.key));
            }
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{InMemoryPgExecutor, PgServiceConfig};
    use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
    use ou_notifications::email_settings::{EmailServer, MailTransportType};
    use ou_notifications::email_templates::EmailEnvelope;
    use sqlx::postgres::PgPoolOptions;

    #[test]
    fn base36_is_javascripts() {
        assert_eq!(to_base36(0), "0");
        assert_eq!(to_base36(35), "z");
        assert_eq!(to_base36(36), "10");
        // (1765584000000).toString(36), run in Node.
        assert_eq!(to_base36(1_765_584_000_000), "mj3j4lc0");
        assert_eq!(to_base36(-5), "0");
    }

    #[test]
    fn a_token_is_the_time_and_six_random_bytes() {
        let token = new_generation_token(36);
        let (time, random) = token.split_once('-').unwrap_or_default();
        assert_eq!(time, "10");
        assert_eq!(random.len(), 12);
        assert!(random.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(new_generation_token(36), token);
    }

    #[test]
    fn errors_are_the_jobs_own() {
        let leaf = std::io::Error::new(std::io::ErrorKind::ConnectionRefused, "connection refused");
        let outer = std::io::Error::other(leaf);
        let caused = failed(outer);
        assert_eq!(caused.message(), "connection refused");
        assert!(caused.causes().is_empty());

        #[derive(Debug)]
        struct Wrapped(std::io::Error);
        impl fmt::Display for Wrapped {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("error sending request")
            }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }
        let nested = failed(Wrapped(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "connection refused",
        )));
        assert_eq!(nested.message(), "error sending request");
        assert_eq!(nested.causes(), ["connection refused".to_string()]);
        assert!(table("ScheduledMaintenance").is_ok());
        assert_eq!(
            table("NoSuchTable").err(),
            Some("the schema has no table NoSuchTable".to_string())
        );
        assert!(root().is_root);
    }

    #[tokio::test]
    async fn executor_deps_builders_debug_read_stored_value_and_cache_bumps_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let mut env = EnvSource::new();
        env.set("ENCRYPTION_SECRET", "primary-sec");
        env.set("HTTP_PROTOCOL", "https");
        env.set("HOST", "app.oneuptime.test/");
        let base = crate::test_helpers::test_deps(pool.clone())
            .with_env(env)
            .with_branding(Arc::new(OneUptimeBranding))
            .with_billing_enabled(true)
            .with_enterprise_edition(true)
            .with_enterprise_features(Arc::new(CommunityEditionFeatures))
            .with_trial_gate(Arc::new(NothingHeldBack))
            .with_workspace_messaging(Arc::new(NoopWorkspaceMessaging))
            .with_workspace_bot_posts(WorkspaceBotPosts::new(
                pool.clone(),
                Arc::new(PgService::new(
                    Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)),
                    ou_db_pg::PgServiceConfig::default(),
                )),
            ));
        assert!(format!("{base:?}").contains("ExecutorDeps"));
        assert_eq!(base.public_base_url(), "https://app.oneuptime.test");
        assert_eq!(base.read_stored_value("plain").as_deref(), Some("plain"));
        assert!(base.branding.product_name().await.is_none());
        let _mail = base.effective_mail_service();

        // Deduplicated bump_cache_generations succeeds cleanly in LocalCacheBackend.
        bump_cache_generations(
            &base,
            "ns-test",
            "desc",
            &["k1".to_string(), "k1".to_string(), "k2".to_string()],
            Duration::from_secs(60),
        )
        .await;
        assert!(base.cache.get("ns-test-k1").await?.is_some());
        assert!(base.cache.get("ns-test-k2").await?.is_some());

        // Blob store resolution & strict session-replay prefix deletion (#16364).
        assert!(base.effective_blob_store()?.is_none());
        let mem_blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
        let with_blob = base.clone().with_blob_store(mem_blob.clone());
        assert!(with_blob.effective_blob_store()?.is_some());
        let mut explicit_env = EnvSource::new();
        explicit_env.set("BLOB_STORE_BACKEND", "memory");
        assert!(base
            .clone()
            .with_env(explicit_env)
            .effective_blob_store()?
            .is_some());

        // Segment encode/decode round-trip and injectivity.
        assert_eq!(sanitize_session_replay_blob_segment("sess-1"), "sess-1");
        let encoded_evil = sanitize_session_replay_blob_segment("../evil/sub");
        assert!(encoded_evil.starts_with("_enc_"));
        assert_eq!(
            decode_session_replay_blob_segment(&encoded_evil),
            "../evil/sub"
        );
        assert_eq!(decode_session_replay_blob_segment("plain"), "plain");

        // Deleting `sess-1` and `../evil/sub` removes ONLY their blobs, leaving `sess-10` untouched.
        mem_blob
            .put("session-replay/p1/sess-1/tab-a/0", Bytes::from_static(b"a"))
            .await?;
        mem_blob
            .put("session-replay/p1/sess-1/tab-b/1", Bytes::from_static(b"b"))
            .await?;
        mem_blob
            .put(
                "session-replay/p1/sess-10/tab-a/0",
                Bytes::from_static(b"keep-neighbor"),
            )
            .await?;
        let evil_key = format!(
            "{}/tab-a/0",
            session_replay_session_blob_prefix("p1", "../evil/sub")
        );
        mem_blob.put(&evil_key, Bytes::from_static(b"evil")).await?;
        let deleted = delete_session_replay_blobs(
            &mem_blob,
            "p1",
            &[
                "sess-1".to_string(),
                "../evil/sub".to_string(),
                String::new(),
            ],
        )
        .await?;
        assert_eq!(deleted, 3);
        assert!(mem_blob
            .get("session-replay/p1/sess-1/tab-a/0")
            .await
            .is_err());
        assert!(mem_blob.get(&evil_key).await.is_err());
        assert_eq!(
            mem_blob
                .get("session-replay/p1/sess-10/tab-a/0")
                .await?
                .as_ref(),
            b"keep-neighbor"
        );
        Ok(())
    }

    #[tokio::test]
    async fn effective_mail_service_blocks_private_smtp_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let cloud_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&service),
            Arc::new(LocalCacheBackend::new(64)),
        )
        .with_env(cloud_env)
        .with_billing_enabled(true);
        let cloud_mail = cloud_deps.effective_mail_service();
        assert!(format!("{cloud_mail:?}").contains("block_private_addresses: true"));
        for host in ["10.0.0.1", "192.168.1.10"] {
            let email = OutgoingEmail {
                to_email: "ops@acme.test".to_string(),
                envelope: EmailEnvelope {
                    subject: "Alert".to_string(),
                    is_subject_literal: true,
                    body: Some("<p>alert</p>".to_string()),
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let opts = EmailSendOptions {
                email_server: Some(EmailServer {
                    id: Some("smtp-1".to_string()),
                    transport_type: MailTransportType::Smtp,
                    host: Some(host.to_string()),
                    port: Some(2525),
                    from_email: "noreply@acme.test".to_string(),
                    from_name: "Acme".to_string(),
                    ..EmailServer::default()
                }),
                ..EmailSendOptions::default()
            };
            let err = cloud_mail
                .send(&email, &opts)
                .await
                .err()
                .ok_or("expected private SMTP refusal")?;
            assert!(
                err.to_string().contains("private network address"),
                "expected private network refusal for {host}, got: {err}"
            );
        }

        let self_hosted_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let self_hosted_deps =
            ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)))
                .with_env(self_hosted_env)
                .with_billing_enabled(false);
        let self_hosted_mail = self_hosted_deps.effective_mail_service();
        assert!(format!("{self_hosted_mail:?}").contains("block_private_addresses: false"));
        Ok(())
    }
}
