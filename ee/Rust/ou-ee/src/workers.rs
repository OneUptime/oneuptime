//! Enterprise Edition background worker job catalog and executors (`#13706`, `#13991`).
//!
//! Owns all **23** Enterprise worker job specifications (`ENTERPRISE_JOBS`) and
//! registers PostgreSQL / ClickHouse / Valkey / Stripe executors for each.

use crate::backup_scheduler::BackupScheduler;
use crate::billing::{BillingProvider, BillingService};
use crate::cloud_marketplace_adapters::{CloudMarketplaceAdapters, CloudMarketplaceSettings};
use crate::cloud_marketplace_usage::{rotate, CloudMarketplaceBilling};
use crate::custom_channel_rules::add_custom_channels_to_everyones_rules;
use crate::license::{EnterpriseFeature, LicenseProvider};
use crate::marketplace::{
    run_self_hosted_usage_job, SelfHostedMarketplaceConfig, SelfHostedUsageTransport,
};
use crate::marketplace_api::{marketplace_http_client, MARKETPLACE_HTTP_TIMEOUT};
use crate::marketplace_clients::HttpSelfHostedUsageTransport;
use crate::pg_billing::{
    billing_settings_from_env, end_subscriptions, subscription_plans_from_env, BillingMailer,
    MeteredReportTuning, PgBillingStore, PgPayAsYouGoService, TelemetrySpend,
    END_SUBSCRIPTIONS_JOB, SETTLE_BALANCE_RECHARGES_JOB, SUBSCRIPTION_STATUS_RUN_BUDGET,
};
use crate::pg_governance::{
    AuditLogExportRunOptions, FailingExport, PgAuditLogRecorder, PgGovernanceStore,
    AUDIT_LOG_EXPORT_LOCK_TIMEOUT, AUDIT_LOG_EXPORT_RUN_BUDGET,
};
use crate::pg_license::{run_report_user_count, PgLicenseStore};
use crate::pg_marketplace::PgMarketplaceStore;
use crate::plan_change_notices::{StoppedByPlan, SubscriptionNotices};
use crate::server::is_billing_enabled;
use crate::session_length::SessionLengthProvider;
use crate::vercel_marketplace_api::VercelMarketplaceApi;
use crate::vercel_marketplace_billing::VercelBilling;
use crate::vercel_marketplace_provider::VercelClient;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_auth::session_length::SessionLengthSource;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::SsrfPolicy;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::owed_notices::register_notice;
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use sqlx::PgPool;
use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use uuid::Uuid;

/// Shared dependencies for all 23 Enterprise worker job executors.
pub struct EnterpriseJobContext {
    /// PostgreSQL pool.
    pub pool: PgPool,
    /// The server's records, with every table's hooks: what a job deletes for a person goes
    /// like what they delete themselves.
    pub records: Arc<PgService>,
    /// Distributed lock (Valkey when configured, local fallback otherwise).
    pub lock: Arc<dyn DistributedLock>,
    /// Environment settings.
    pub env: EnvSource,
    /// Process-wide Enterprise license provider.
    pub license: Arc<LicenseProvider>,
    /// Process-wide session length provider.
    pub session_lengths: Arc<SessionLengthProvider>,
    /// ClickHouse + PG audit log recorder.
    pub audit_recorder: Arc<PgAuditLogRecorder>,
    /// PG-backed governance store.
    pub governance_store: Arc<PgGovernanceStore>,
    /// Optional Stripe billing provider (`BILLING_ENABLED=true`).
    pub billing_provider: Option<Arc<dyn BillingProvider>>,
    /// Optional self-hosted Kubernetes marketplace metering transport override
    /// (defaults to live [`HttpSelfHostedUsageTransport`] built from env).
    pub self_hosted_transport: Option<Arc<dyn SelfHostedUsageTransport>>,
    /// The live self-hosted reporter, one per process and settings, as Node keeps
    /// it: it caches its STS session, its managed identity's token or its Google
    /// access token.
    self_hosted_reporter: Mutex<
        Option<(
            SelfHostedMarketplaceConfig,
            Arc<HttpSelfHostedUsageTransport>,
        )>,
    >,
    /// The cloud marketplaces OneUptime Cloud sells through, made once from its
    /// settings (`MarketplaceAdapters`): each holds a client that caches its token.
    cloud_marketplace_adapters: OnceLock<Arc<CloudMarketplaceAdapters>>,
    /// Vercel's API, which its teams are billed through.
    vercel_marketplace_api: VercelMarketplaceApi,
    /// Optional shared cache backend (Valkey or local) for pass cursors and PAYG cache.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Where telemetry is, for the metered report to stage its usage from.
    pub clickhouse: Option<ClickHouseClient>,
    /// Semaphore mutex backend for distributed billing locks.
    pub semaphore: Arc<Semaphore>,
    /// Optional transactional billing mailer (`ProjectSubscriptionOverdue.hbs`).
    pub billing_mailer: Option<Arc<dyn BillingMailer>>,
    /// Who hears that a project's subscription changed.
    pub notices: SubscriptionNotices,
    /// Base dashboard URL for overdue email links.
    pub dashboard_url: String,
    /// The backup scheduler of this worker: `Backup:RunBackups`'s ticks share it, and a run it
    /// started goes on in this worker after the tick that started it returned.
    pub backups: Arc<BackupScheduler>,
}

impl fmt::Debug for EnterpriseJobContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnterpriseJobContext")
            .field("has_billing_provider", &self.billing_provider.is_some())
            .finish_non_exhaustive()
    }
}

impl EnterpriseJobContext {
    /// Creates an [`EnterpriseJobContext`] with the default local lock fallback
    /// when `lock` is `None`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pool: PgPool,
        lock: Option<Arc<dyn DistributedLock>>,
        env: EnvSource,
        license: Arc<LicenseProvider>,
        session_lengths: Arc<SessionLengthProvider>,
        audit_recorder: Arc<PgAuditLogRecorder>,
        governance_store: Arc<PgGovernanceStore>,
        billing_provider: Option<Arc<dyn BillingProvider>>,
    ) -> Self {
        let semaphore = Arc::new(Semaphore::in_process());
        let backups = Arc::new(BackupScheduler::new(
            Arc::clone(&governance_store),
            Arc::clone(&semaphore),
        ));
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        Self {
            records: Arc::new(PgService::new(executor, PgServiceConfig::without_key())),
            pool,
            lock: lock.unwrap_or_else(|| Arc::new(LocalCacheBackend::new(64))),
            env,
            license,
            session_lengths,
            audit_recorder,
            governance_store,
            billing_provider,
            self_hosted_transport: None,
            self_hosted_reporter: Mutex::new(None),
            cloud_marketplace_adapters: OnceLock::new(),
            vercel_marketplace_api: VercelMarketplaceApi::new(marketplace_http_client(
                MARKETPLACE_HTTP_TIMEOUT,
            )),
            cache: None,
            clickhouse: None,
            semaphore,
            billing_mailer: None,
            notices: SubscriptionNotices::default(),
            dashboard_url: String::new(),
            backups,
        }
    }

    /// Replaces the records, which are written straight into the database without it.
    #[must_use]
    pub fn with_records(mut self, records: Arc<PgService>) -> Self {
        self.records = records;
        self
    }

    /// Replaces the outbound self-hosted Kubernetes marketplace transport.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_self_hosted_transport(
        mut self,
        transport: Arc<dyn SelfHostedUsageTransport>,
    ) -> Self {
        self.self_hosted_transport = Some(transport);
        self
    }

    /// The reporter for complete self-hosted marketplace settings
    /// (`getCachedReporter`): the override, or the live one for `config`, made once
    /// per settings.
    fn self_hosted_transport_for(
        &self,
        config: &SelfHostedMarketplaceConfig,
    ) -> Arc<dyn SelfHostedUsageTransport> {
        if let Some(transport) = &self.self_hosted_transport {
            return Arc::clone(transport);
        }
        let mut cached = self.self_hosted_reporter.lock();
        let kept = cached
            .as_ref()
            .filter(|(settings, _)| settings == config)
            .map(|(_, reporter)| Arc::clone(reporter));
        kept.unwrap_or_else(|| {
            let reporter = Arc::new(HttpSelfHostedUsageTransport::from_env(
                config.clone(),
                &self.env,
            ));
            *cached = Some((config.clone(), Arc::clone(&reporter)));
            reporter
        })
    }

    /// Replaces the cloud marketplaces' adapters (their APIs on other origins).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_cloud_marketplace_adapters(self, adapters: CloudMarketplaceAdapters) -> Self {
        let _ = self.cloud_marketplace_adapters.set(Arc::new(adapters));
        self
    }

    /// Replaces Vercel's API (one on another origin).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_vercel_marketplace_api(mut self, api: VercelMarketplaceApi) -> Self {
        self.vercel_marketplace_api = api;
        self
    }

    /// The adapters of the marketplaces this server is set up for (`MarketplaceAdapters`).
    fn cloud_marketplace_adapters(&self) -> Arc<CloudMarketplaceAdapters> {
        Arc::clone(self.cloud_marketplace_adapters.get_or_init(|| {
            let settings = CloudMarketplaceSettings::from_env(&self.env);
            Arc::new(CloudMarketplaceAdapters::from_settings(&settings))
        }))
    }

    /// Attaches a shared cache backend (Valkey or local).
    pub fn with_cache(mut self, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        self.cache = cache;
        self
    }

    /// Attaches the ClickHouse telemetry is in, which the metered report stages usage from.
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Attaches a [`Semaphore`] backend for distributed locks: the backup lock is taken from
    /// it too.
    pub fn with_semaphore(mut self, semaphore: Arc<Semaphore>) -> Self {
        self.backups = Arc::new(BackupScheduler::new(
            Arc::clone(&self.governance_store),
            Arc::clone(&semaphore),
        ));
        self.semaphore = semaphore;
        self
    }

    /// Replaces the backup scheduler (tests: a shorter heartbeat).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_backup_scheduler(mut self, backups: Arc<BackupScheduler>) -> Self {
        self.backups = backups;
        self
    }

    /// Attaches a [`BillingMailer`] for overdue subscription emails.
    pub fn with_billing_mailer(mut self, mailer: Option<Arc<dyn BillingMailer>>) -> Self {
        self.billing_mailer = mailer;
        self
    }

    /// The same, telling `notices` of every change of a project's subscription.
    #[must_use]
    pub fn telling(mut self, notices: SubscriptionNotices) -> Self {
        self.notices = notices;
        self
    }

    /// Sets the base dashboard URL used in overdue subscription emails.
    pub fn with_dashboard_url(mut self, url: impl Into<String>) -> Self {
        self.dashboard_url = url.into();
        self
    }
}

/// Executor dispatching all 23 Enterprise Edition worker jobs to their
/// PostgreSQL / ClickHouse / Valkey / Stripe domain stores.
#[derive(Debug)]
pub struct EnterpriseJobExecutor {
    ctx: Arc<EnterpriseJobContext>,
}

impl EnterpriseJobExecutor {
    /// Creates a new Enterprise job executor backed by `ctx`.
    pub fn new(ctx: Arc<EnterpriseJobContext>) -> Self {
        Self { ctx }
    }

    /// Whether an Enterprise feature is active here (Node's `EnterpriseEdition.isFeatureActive`):
    /// always on OneUptime Cloud (billing enabled), and otherwise while the license includes it.
    async fn feature_is_active(&self, feature: EnterpriseFeature, now: DateTime<Utc>) -> bool {
        crate::server::is_billing_enabled(&self.ctx.env)
            || self.ctx.license.is_feature_active(feature, now).await
    }
}

fn job_err(err: impl std::error::Error + 'static) -> HandlerError {
    HandlerError::caused_by(&err)
}

/// The project a queued billing job is for: its `data.projectId`, where the billing hooks put
/// it when they queue the job (`billing_hooks::enqueue_billing_job`), as Node's job read
/// `job.data.projectId`.
fn payload_project_id(ctx: &WorkerJobContext) -> Option<Uuid> {
    ctx.payload
        .get("data")
        .and_then(|data| data.get("projectId"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
}

/// A queued billing job that does not say which project it is for, dropped as Node dropped it
/// (`ReportActiveMonitorUsage.ts`, `SyncTeamMemberSeats.ts`): it is never run for every project.
fn dropped_without_project(spec: &JobSpec) -> JobExecutionResult {
    let job = spec.name;
    tracing::warn!("{job}: a job that does not say which project it is for was dropped.");
    JobExecutionResult {
        records_processed: 0,
        summary: "dropped: the job does not say which project it is for".to_string(),
    }
}

impl EnterpriseJobExecutor {
    async fn execute_governance_job(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
        now: DateTime<Utc>,
    ) -> Result<(u64, String), HandlerError> {
        match spec.name {
            "AuditLog:EndSessionsThatRanOut" => {
                let lengths = self
                    .ctx
                    .session_lengths
                    .user_session_lengths()
                    .await
                    .map_err(job_err)?;
                let count = self
                    .ctx
                    .audit_recorder
                    .end_sessions_that_ran_out(lengths, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok((count, format!("ended {count} expired user session(s)")))
            }
            "AuditLogExport:ExportAuditLogs" => {
                let is_billing_enabled = crate::server::is_billing_enabled(&self.ctx.env);
                let ssrf_policy = SsrfPolicy {
                    allowlist: self.ctx.governance_store.webhook_ssrf_policy().allowlist,
                    ..PgGovernanceStore::audit_export_ssrf_policy_from_env(
                        &self.ctx.env,
                        is_billing_enabled,
                    )
                };
                self.ctx
                    .governance_store
                    .set_webhook_ssrf_policy(ssrf_policy);
                let is_exporting_active = self
                    .feature_is_active(EnterpriseFeature::AuditLogs, now)
                    .await;
                let run = self
                    .ctx
                    .governance_store
                    .run_pending_audit_exports(
                        AuditLogExportRunOptions {
                            is_exporting_active,
                            is_billing_enabled,
                            semaphore: &self.ctx.semaphore,
                            run_budget: AUDIT_LOG_EXPORT_RUN_BUDGET,
                            retry_delay: Duration::from_secs(1),
                            lock_timeout: AUDIT_LOG_EXPORT_LOCK_TIMEOUT,
                        },
                        now,
                    )
                    .await
                    .map_err(job_err)?;
                ctx.report.partial(
                    "audit log exports",
                    run.failed,
                    run.exports,
                    run.first_error.clone(),
                );
                let summary = match run.skipped {
                    Some(_) => {
                        "nothing was exported: the license does not cover audit logs".to_string()
                    }
                    None => format!(
                        "sent {} entries in {} batch(es) of {} export(s); {} export(s) failed at their destination",
                        run.delivered, run.batches, run.exports, run.destination_failures
                    ),
                };
                Ok((run.delivered, summary))
            }
            "Backup:RunBackups" => {
                self.ctx
                    .governance_store
                    .set_mailer(self.ctx.billing_mailer.clone());
                let is_backups_active = self
                    .feature_is_active(EnterpriseFeature::Backups, now)
                    .await;
                let tick = self
                    .ctx
                    .backups
                    .tick(&self.ctx.env, is_backups_active, now)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok((tick.count(), tick.summary()))
            }
            "OnCallDutyPolicy:AddCustomChannelToEveryonesRules" => {
                if !self
                    .feature_is_active(EnterpriseFeature::CustomNotificationChannels, now)
                    .await
                {
                    return Ok((
                        0,
                        "custom channels are not active under this license: no channel was added to anyone's rules".to_string(),
                    ));
                }
                let run = add_custom_channels_to_everyones_rules(&self.ctx.pool, now)
                    .await
                    .map_err(job_err)?;
                let added = run.finished + run.joined;
                ctx.report.partial(
                    "additions to on-call rules",
                    run.failed,
                    added,
                    run.first_error,
                );
                let left = if run.failed > 0 {
                    format!(
                        "; {} failed and are tried again by the next run",
                        run.failed
                    )
                } else {
                    String::new()
                };
                Ok((
                    added,
                    format!(
                        "added {} custom channel(s) to everyone's on-call rules, and those that are on again to the rules of {} people who had joined while they were off{left}",
                        run.finished, run.joined
                    ),
                ))
            }
            _ => crate::instance_health::run_instance_health_job(&self.ctx, spec.name, now)
                .await
                .map_err(HandlerError::Failed),
        }
    }

    async fn execute_license_job(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
        license_store: &PgLicenseStore,
        now: DateTime<Utc>,
    ) -> Result<(u64, String), HandlerError> {
        match spec.name {
            "EnterpriseLicense:ReportUserCount" => {
                let outcome =
                    run_report_user_count(license_store, &self.ctx.license, &self.ctx.env, now)
                        .await
                        .map_err(HandlerError::Failed)?;
                Ok((
                    u64::from(outcome.reported),
                    format!(
                        "user count report: reported={}, local_users={}",
                        outcome.reported, outcome.local_user_count
                    ),
                ))
            }
            _ if !is_billing_enabled(&self.ctx.env) => {
                tracing::debug!("{} Billing is not enabled. Skipping job.", spec.name);
                Ok((
                    0,
                    "billing is not enabled; skipped cloud license job".to_string(),
                ))
            }
            "EnterpriseLicense:ReconcileInstanceUsage" => {
                let ids = license_store.list_license_ids().await.map_err(job_err)?;
                let local_cache = LocalCacheBackend::new(1);
                let run = rotate(
                    self.ctx.cache.as_deref().unwrap_or(&local_cache),
                    spec.name,
                    &ctx.deadline,
                    ids,
                    Uuid::to_string,
                    |id| format!("The users of license {id} could not be counted."),
                    |id| async move {
                        let counted = license_store.reconcile_license_usage(id, now).await;
                        counted.map(drop).map_err(|err| err.to_string())
                    },
                )
                .await;
                let reconciled = run.started - run.failed;
                ctx.report
                    .partial("licenses", run.failed, reconciled, run.first_error);
                Ok((
                    reconciled,
                    format!(
                        "reconciled {reconciled} of {} enterprise license(s)",
                        run.started
                    ),
                ))
            }
            "EnterpriseLicense:SendCustomerLicenseEmails" => {
                let run = license_store
                    .process_pending_customer_emails(now)
                    .await
                    .map_err(job_err)?;
                Ok((
                    run.sent,
                    format!(
                        "sent {} license or renewal email(s); {} the mail service took for nobody, tried again in a quarter hour; {} new license(s) wait for a contact; {} license(s) took their expiry as their customer's; {} license(s) failed and are tried again by the next run",
                        run.sent, run.undelivered, run.waiting, run.started, run.failed
                    ),
                ))
            }
            _ => {
                let run = license_store
                    .process_expiry_reminders(now)
                    .await
                    .map_err(job_err)?;
                Ok((
                    run.user_limit_emails + run.expiry_reminders,
                    format!(
                        "sent {} user limit email(s) and {} expiry reminder(s); {} license(s) failed and are tried again by the next run",
                        run.user_limit_emails, run.expiry_reminders, run.failed
                    ),
                ))
            }
        }
    }

    async fn execute_marketplace_job(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
        plans: &ou_billing::SubscriptionPlans,
        marketplace_store: &PgMarketplaceStore,
        now: DateTime<Utc>,
    ) -> Result<(u64, String), HandlerError> {
        match spec.name {
            "EnterpriseMarketplace:ReportUsage" => {
                let run = run_self_hosted_usage_job(
                    &SelfHostedMarketplaceConfig::read(&self.ctx.env),
                    is_billing_enabled(&self.ctx.env),
                    &|config: &SelfHostedMarketplaceConfig| {
                        self.ctx.self_hosted_transport_for(config)
                    },
                    self.ctx.lock.as_ref(),
                    marketplace_store,
                    now,
                )
                .await
                .map_err(job_err)?;
                if run.license_changed() {
                    self.ctx.license.invalidate();
                    let _ = self.ctx.license.get_snapshot(Utc::now()).await;
                }
                Ok((run.reports_sent(), run.summary()))
            }
            "Marketplace:ReportUsage" | "Marketplace:SyncPurchases" => {
                if !is_billing_enabled(&self.ctx.env) {
                    tracing::debug!("{} Billing is not enabled. Skipping job.", spec.name);
                    return Ok((
                        0,
                        "billing is not enabled: no marketplace bills a project here".to_string(),
                    ));
                }
                let adapters = self.ctx.cloud_marketplace_adapters();
                let local_cache = LocalCacheBackend::new(64);
                let billing = CloudMarketplaceBilling {
                    pool: &self.ctx.pool,
                    adapters: &adapters,
                    plans,
                    semaphore: &self.ctx.semaphore,
                    cache: self.ctx.cache.as_deref().unwrap_or(&local_cache),
                    notices: &self.ctx.notices,
                };
                if spec.name == "Marketplace:ReportUsage" {
                    let run = billing
                        .report_all(spec.name, &ctx.deadline)
                        .await
                        .map_err(HandlerError::Failed)?;
                    let done = run.started - run.failed;
                    ctx.report
                        .partial("purchases", run.failed, done, run.first_error.clone());
                    Ok((
                        done,
                        format!(
                            "reported the usage of {done} of {} marketplace purchase(s)",
                            run.started
                        ),
                    ))
                } else {
                    let run = billing
                        .sync_all(spec.name, &ctx.deadline)
                        .await
                        .map_err(HandlerError::Failed)?;
                    let done = run.started - run.failed;
                    ctx.report
                        .partial("purchases", run.failed, done, run.first_error.clone());
                    Ok((done, run.sync_summary()))
                }
            }
            _ => {
                if !is_billing_enabled(&self.ctx.env) {
                    tracing::debug!("{} Billing is not enabled. Skipping job.", spec.name);
                    return Ok((
                        0,
                        "billing is not enabled: no team is billed through Vercel Marketplace here"
                            .to_string(),
                    ));
                }
                if VercelClient::from_env(&self.ctx.env).is_none() {
                    tracing::debug!(
                        "{} Vercel Marketplace is not set up. Skipping job.",
                        spec.name
                    );
                    return Ok((
                        0,
                        "Vercel Marketplace is not set up: no team is billed through it here"
                            .to_string(),
                    ));
                }
                let adapters = self.ctx.cloud_marketplace_adapters();
                let local_cache = LocalCacheBackend::new(64);
                let secret = self.ctx.env.encryption_secret();
                let previous = self.ctx.env.previous_encryption_secret();
                let billing = VercelBilling {
                    marketplace: CloudMarketplaceBilling {
                        pool: &self.ctx.pool,
                        adapters: &adapters,
                        plans,
                        semaphore: &self.ctx.semaphore,
                        cache: self.ctx.cache.as_deref().unwrap_or(&local_cache),
                        notices: &self.ctx.notices,
                    },
                    api: &self.ctx.vercel_marketplace_api,
                    encryption_secret: secret.as_deref().unwrap_or("secret"),
                    previous_encryption_secret: previous.as_deref(),
                };
                let run = billing.run_all(&self.ctx.records, spec.name, &ctx.deadline);
                let run = run.await;
                let run = run.map_err(HandlerError::Failed)?;
                let done = run.started - run.failed;
                ctx.report.partial(
                    "Vercel installations",
                    run.failed,
                    done,
                    run.first_error.clone(),
                );
                Ok((
                    done,
                    format!("billed {done} of {} Vercel installation(s)", run.started),
                ))
            }
        }
    }

    async fn execute_billing_job(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
        plans: &ou_billing::SubscriptionPlans,
        now: DateTime<Utc>,
    ) -> Result<JobExecutionResult, HandlerError> {
        let billing_store = Arc::new(
            PgBillingStore::new(self.ctx.pool.clone())
                .with_clickhouse(self.ctx.clickhouse.clone())
                .telling(self.ctx.notices.clone()),
        );
        let billing_settings = billing_settings_from_env(&self.ctx.env);
        let billing_service =
            BillingService::new(billing_settings, self.ctx.billing_provider.clone());
        let payg = PgPayAsYouGoService::new(
            Arc::clone(&billing_store),
            self.ctx.cache.clone(),
            plans.clone(),
        );
        let (records, summary) = match spec.name {
            "ActiveMonitoring:ReportUsage" => {
                let Some(project_id) = payload_project_id(ctx) else {
                    return Ok(dropped_without_project(spec));
                };
                let count = billing_store
                    .report_active_monitor_usage_with_provider(
                        project_id,
                        &billing_service,
                        &payg,
                        now,
                    )
                    .await
                    .map_err(HandlerError::Failed)?;
                (
                    count,
                    format!("reported the active monitors of project {project_id}"),
                )
            }
            "MeteredPlan:ReportTelemetryMeteredPlan" => {
                let tuning = MeteredReportTuning::from_env(&self.ctx.env);
                let count = billing_store
                    .report_telemetry_metered_plan_with_tuning(
                        &billing_service,
                        &payg,
                        self.ctx.cache.as_deref(),
                        &self.ctx.semaphore,
                        now,
                        false,
                        tuning,
                        &ctx.deadline,
                    )
                    .await
                    .map_err(HandlerError::Failed)?;
                (
                    count,
                    format!("reported {count} telemetry metered billing row(s)"),
                )
            }
            "PaymentProvider:CheckSubscriptionStatus" => {
                if !is_billing_enabled(&self.ctx.env) {
                    (
                        0,
                        "billing disabled; skipped subscription status check".to_string(),
                    )
                } else {
                    let run = billing_store
                        .check_subscription_statuses_with_pass(
                            self.ctx.billing_provider.as_deref(),
                            self.ctx.cache.as_deref(),
                            now,
                            false,
                            SUBSCRIPTION_STATUS_RUN_BUDGET,
                            &ctx.deadline,
                        )
                        .await
                        .map_err(HandlerError::Failed)?;
                    let done = run.subscriptions_read.saturating_sub(run.failed);
                    ctx.report
                        .partial("subscriptions", run.failed, done, run.first_error);
                    let count = run.statuses_written;
                    (
                        count,
                        format!("reconciled {count} subscription/trial status(es)"),
                    )
                }
            }
            END_SUBSCRIPTIONS_JOB => {
                let provider = self.ctx.billing_provider.as_deref();
                end_subscriptions(&self.ctx.pool, provider, &self.ctx.notices, ctx).await?
            }
            "PaymentProvider:PopulatePlanNameInProject" => {
                if !billing_service.is_billing_enabled() {
                    (
                        0,
                        "billing disabled; skipped plan name backfill".to_string(),
                    )
                } else {
                    let count = billing_store
                        .populate_missing_plan_names_with_plans(plans)
                        .await
                        .map_err(job_err)?;
                    (count, format!("populated plan name for {count} project(s)"))
                }
            }
            "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue" => {
                if !is_billing_enabled(&self.ctx.env) {
                    (
                        0,
                        "billing disabled; skipped overdue subscription emails".to_string(),
                    )
                } else {
                    let count = billing_store
                        .send_overdue_subscription_emails(
                            self.ctx.billing_mailer.as_deref(),
                            &self.ctx.dashboard_url,
                        )
                        .await
                        .map_err(job_err)?;
                    (count, format!("notified {count} overdue project(s)"))
                }
            }
            SETTLE_BALANCE_RECHARGES_JOB => match self.ctx.billing_provider.as_deref() {
                None => (
                    0,
                    "billing is not enabled: no balance is recharged".to_string(),
                ),
                Some(provider) => {
                    let count = provider.settle_balance_recharges().await.map_err(job_err)?;
                    (count, format!("settled {count} balance recharge(s)"))
                }
            },
            "PaymentProvider:UpdateTeamMembersIfNull" => {
                if !is_billing_enabled(&self.ctx.env) {
                    (
                        0,
                        "billing disabled; skipped team member seat reconciliation".to_string(),
                    )
                } else {
                    let count = billing_store
                        .reconcile_drifted_seats(
                            self.ctx.billing_provider.as_deref(),
                            plans,
                            &self.ctx.semaphore,
                            &ctx.deadline,
                        )
                        .await
                        .map_err(HandlerError::Failed)?;
                    (
                        count,
                        format!("updated team seat count on {count} project(s)"),
                    )
                }
            }
            _ => {
                let Some(project_id) = payload_project_id(ctx) else {
                    return Ok(dropped_without_project(spec));
                };
                let Some(provider) = self.ctx.billing_provider.as_deref() else {
                    return Ok(JobExecutionResult {
                        records_processed: 0,
                        summary: "billing is not enabled: there are no seats to sync".to_string(),
                    });
                };
                let seats = billing_store
                    .sync_project_seats_locked(project_id, Some(provider), &self.ctx.semaphore)
                    .await
                    .map_err(HandlerError::Failed)?;
                (
                    1,
                    format!("synced the seats of project {project_id} to {seats}"),
                )
            }
        };
        Ok(JobExecutionResult {
            records_processed: records,
            summary,
        })
    }
}

#[async_trait]
impl DomainJobExecutor for EnterpriseJobExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        let plans = subscription_plans_from_env(&self.ctx.env);
        let license_store = PgLicenseStore::from_env(self.ctx.pool.clone(), &self.ctx.env);
        license_store.set_mailer(self.ctx.billing_mailer.clone(), &self.ctx.dashboard_url);
        let marketplace_store = PgMarketplaceStore::new(self.ctx.pool.clone());

        let (records, summary) = match spec.name {
            "AuditLog:EndSessionsThatRanOut"
            | "AuditLogExport:ExportAuditLogs"
            | "Backup:RunBackups"
            | "OnCallDutyPolicy:AddCustomChannelToEveryonesRules"
            | "InstanceHealth:EvaluatePostgresHealth"
            | "InstanceHealth:EvaluateRedisHealth" => {
                self.execute_governance_job(spec, ctx, now).await?
            }
            "EnterpriseLicense:ReconcileInstanceUsage"
            | "EnterpriseLicense:ReportUserCount"
            | "EnterpriseLicense:SendCustomerLicenseEmails"
            | "EnterpriseLicense:SendLicenseNotificationEmails" => {
                self.execute_license_job(spec, ctx, &license_store, now)
                    .await?
            }
            "EnterpriseMarketplace:ReportUsage"
            | "Marketplace:ReportUsage"
            | "Marketplace:SyncPurchases"
            | "Marketplace:VercelBilling" => {
                self.execute_marketplace_job(spec, ctx, &plans, &marketplace_store, now)
                    .await?
            }
            "ActiveMonitoring:ReportUsage"
            | "MeteredPlan:ReportTelemetryMeteredPlan"
            | "PaymentProvider:CheckSubscriptionStatus"
            | END_SUBSCRIPTIONS_JOB
            | "PaymentProvider:PopulatePlanNameInProject"
            | "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue"
            | SETTLE_BALANCE_RECHARGES_JOB
            | "PaymentProvider:UpdateTeamMembersIfNull"
            | "TeamMember:SyncSubscriptionSeats" => {
                return self.execute_billing_job(spec, ctx, &plans, now).await;
            }
            unknown => {
                return Err(HandlerError::Failed(format!(
                    "unknown enterprise worker job: {unknown}"
                )));
            }
        };

        Ok(JobExecutionResult {
            records_processed: records,
            summary,
        })
    }
}

/// Exact count of Enterprise worker jobs (20 scheduled + 3 billing one-offs).
pub const ENTERPRISE_TOTAL_JOB_COUNT: usize = 23;

/// Complete Enterprise Edition worker job catalog (owned strictly under `ee/`, #13991).
pub static ENTERPRISE_JOBS: [JobSpec; ENTERPRISE_TOTAL_JOB_COUNT] = [
    JobSpec {
        name: "ActiveMonitoring:ReportUsage",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "AuditLog:EndSessionsThatRanOut",
        domain: JobDomain::EnterpriseAudit,
        kind: JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: None,
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "AuditLogExport:ExportAuditLogs",
        domain: JobDomain::EnterpriseAudit,
        kind: JobKind::ScheduledCron {
            schedule: "* * * * *",
            dev_schedule: None,
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "Backup:RunBackups",
        domain: JobDomain::EnterpriseBackup,
        kind: JobKind::ScheduledCron {
            schedule: "* * * * *",
            dev_schedule: None,
            run_on_startup: true,
        },
        queue: QueueName::Worker,
        // The tick returns once a run has started; the run goes on in the worker however long
        // it takes (Node's RUN_BACKUPS_JOB_TIMEOUT_IN_MS).
        timeout_ms: 240000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "EnterpriseLicense:ReconcileInstanceUsage",
        domain: JobDomain::EnterpriseLicense,
        kind: JobKind::ScheduledCron {
            schedule: "0 * * * *",
            dev_schedule: Some("*/5 * * * *"),
            run_on_startup: true,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "EnterpriseLicense:ReportUserCount",
        domain: JobDomain::EnterpriseLicense,
        kind: JobKind::ScheduledCron {
            schedule: "0 8 * * *",
            dev_schedule: Some("*/5 * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "EnterpriseLicense:SendCustomerLicenseEmails",
        domain: JobDomain::EnterpriseLicense,
        kind: JobKind::ScheduledCron {
            schedule: "* * * * *",
            dev_schedule: None,
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "EnterpriseLicense:SendLicenseNotificationEmails",
        domain: JobDomain::EnterpriseLicense,
        kind: JobKind::ScheduledCron {
            schedule: "0 8 * * *",
            dev_schedule: Some("*/5 * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "EnterpriseMarketplace:ReportUsage",
        domain: JobDomain::EnterpriseMarketplace,
        kind: JobKind::ScheduledCron {
            schedule: "*/15 * * * *",
            dev_schedule: None,
            run_on_startup: true,
        },
        queue: QueueName::Worker,
        timeout_ms: 600000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "InstanceHealth:EvaluatePostgresHealth",
        domain: JobDomain::EnterpriseHealth,
        kind: JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: None,
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 900000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "InstanceHealth:EvaluateRedisHealth",
        domain: JobDomain::EnterpriseHealth,
        kind: JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: None,
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 900000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "Marketplace:ReportUsage",
        domain: JobDomain::EnterpriseMarketplace,
        kind: JobKind::ScheduledCron {
            schedule: "1 * * * *",
            dev_schedule: Some("*/5 * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 3000000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "Marketplace:SyncPurchases",
        domain: JobDomain::EnterpriseMarketplace,
        kind: JobKind::ScheduledCron {
            schedule: "0 8 * * *",
            dev_schedule: Some("*/15 * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 7200000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "Marketplace:VercelBilling",
        domain: JobDomain::EnterpriseMarketplace,
        kind: JobKind::ScheduledCron {
            schedule: "15 * * * *",
            dev_schedule: Some("*/5 * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 2400000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "MeteredPlan:ReportTelemetryMeteredPlan",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::ScheduledCron {
            schedule: "0 * * * *",
            dev_schedule: Some("*/5 * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 3300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "OnCallDutyPolicy:AddCustomChannelToEveryonesRules",
        domain: JobDomain::EnterpriseNotifications,
        kind: JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: None,
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "PaymentProvider:CheckSubscriptionStatus",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::ScheduledCron {
            schedule: "0 * * * *",
            dev_schedule: Some("*/5 * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 1800000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: END_SUBSCRIPTIONS_JOB,
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "PaymentProvider:PopulatePlanNameInProject",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::ScheduledCron {
            schedule: "0 0 * * 0",
            dev_schedule: None,
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::ScheduledCron {
            schedule: "0 8 * * *",
            dev_schedule: Some("* * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: SETTLE_BALANCE_RECHARGES_JOB,
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::ScheduledCron {
            schedule: "*/5 * * * *",
            dev_schedule: Some("* * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 600000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "PaymentProvider:UpdateTeamMembersIfNull",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::ScheduledCron {
            schedule: "*/15 * * * *",
            dev_schedule: Some("* * * * *"),
            run_on_startup: false,
        },
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
    JobSpec {
        name: "TeamMember:SyncSubscriptionSeats",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 300000,
        allow_overlap: false,
        is_enterprise: true,
    },
];

/// Returns all **23** Enterprise Edition worker job descriptors (20 scheduled + 3 billing one-offs).
pub fn enterprise_job_catalog() -> &'static [JobSpec] {
    &ENTERPRISE_JOBS
}

/// Registers all **23** Enterprise Edition worker job specs and executors into `executors`.
pub fn register_enterprise_worker_jobs(
    executors: &mut DomainExecutorRegistry,
    ctx: Arc<EnterpriseJobContext>,
) {
    executors.register_extra_jobs(enterprise_job_catalog());
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(EnterpriseJobExecutor::new(ctx));
    for spec in enterprise_job_catalog() {
        executors.register_job(spec.name, Arc::clone(&executor));
    }
}

/// Registers the jobs that tell a project's people, or the people who run the server, what the
/// Enterprise Edition owes them ([`ou_workers::owed_notices`]).
pub fn register_owed_notices(executors: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<StoppedByPlan>(executors, deps);
    register_notice::<TelemetrySpend>(executors, deps);
    register_notice::<FailingExport>(executors, deps);
}
