//! The app-level routes the ingress, KEDA/monitoring scrapers, and the Admin
//! Dashboard ask OneUptime (#14023), as the Node app answers them:
//!
//! - `POST /api/ingress/certificates`: the TLS certificates nginx serves, for
//!   the ingress's certificate fetch, behind the cluster key
//!   (`App/API/IngressCertificates.ts`);
//! - `GET /api/status-page/custom-domain-allowed`: whether a name is a
//!   verified custom domain, for an ingress that issues certificates on
//!   demand (`App/API/CustomDomainAllowed.ts`);
//! - `GET /status/health`: OneUptime Health in a word, for monitors outside
//!   the installation (`App/API/StatusHealth.ts`), backed by
//!   [`health_findings::PgInstallationHealthFindings`] when wired;
//! - `GET /metrics/probe-scheduling`: unauthenticated fleet probe scheduling
//!   metrics from PostgreSQL `"Probe"`/`"MonitorProbe"` + Valkey
//!   (`App/API/Metrics.ts`);
//! - `GET /api/admin/health` (and `/api/admin/health/doctor`): master-admin
//!   instance health summary across PostgreSQL, ClickHouse, Valkey, queues,
//!   workers, probes, and process system metrics (`App/API/AdminHealth.ts`);
//! - `GET`/`POST /api/admin/log-level` and `POST /api/admin/log-level/end`:
//!   master-admin dynamic tracing log level inspection & temporary raises
//!   (`App/API/AdminLogLevel.ts`), each recorded in Instance Logs
//!   ([`raised_log_level_audit`]);
//! - `GET /api/admin/configuration`: master-admin redacted server
//!   configuration inspection (`App/API/AdminConfiguration.ts`);
//! - `GET`/`POST /api/admin/self-monitoring`: master-admin self-monitoring
//!   status, toggle, and probe heartbeats (`App/API/AdminSelfMonitoring.ts`).
//!
//! [`build_admin_router`] gives them to the app's router.

pub mod address_check;
pub mod address_check_findings;
pub mod admin_configuration;
pub mod admin_health;
pub mod admin_health_routes;
pub mod admin_log_level;
pub mod admin_self_monitoring;
pub mod answers;
pub mod capacity_plan;
pub mod certificate_order_failures;
pub mod certificates;
pub mod clickhouse_disk_forecast;
pub mod clickhouse_growth;
pub mod clickhouse_health;
pub mod clickhouse_insert_refusals;
mod clickhouse_replica_disks;
pub mod clickhouse_retention;
pub mod clickhouse_schema;
pub mod clock;
pub mod clock_skew;
pub mod custom_channels;
pub mod custom_domain_allowed;
pub mod custom_domain_renewals;
pub mod datastore_failure;
mod datastore_ping;
pub mod datastore_versions;
pub mod delivery_ledger;
pub mod enterprise_dashboards;
pub mod enterprise_license;
pub mod extended_channels;
pub mod fleet_logs;
pub mod fleet_processes;
pub mod global_probe_release;
pub mod global_probes_behind;
pub mod global_probes_disconnected;
pub mod health_actions;
pub mod health_catalogue;
pub mod health_findings;
pub mod health_history;
pub mod host_checks;
pub mod ingress_certificates;
pub mod instance_capacity;
pub mod instance_capacity_read;
pub mod instance_changes;
pub mod instance_health_log;
pub mod master_admin_auth;
pub mod migration_status;
pub mod network_check;
pub mod network_page;
pub mod network_targets;
pub mod opened_address;
pub mod own_work;
pub mod pgbouncer_pools;
pub mod postgres_health;
pub mod probe_behind;
pub mod probe_fleet;
pub mod probe_scheduling;
pub mod probe_work_refusals;
pub mod process_health;
pub mod process_registry;
pub mod queue_health;
pub mod raised_log_level_audit;
mod read_replica;
pub mod realtime_connections;
pub mod receiving_history;
pub mod runtime_config;
pub mod scheduled_jobs;
pub mod server_setup;
pub mod server_setup_backups;
pub mod shared_visitor_addresses;
pub mod status_health;
pub mod stored_answer;
pub mod support_bundle;
pub mod support_bundle_probes;
pub mod telemetry_refusals;
pub mod text;
pub mod tls_certificates;
pub mod twilio_callbacks;
pub mod update_available;
pub mod upgrade_health;
pub mod upgrade_report;
pub mod valkey_health;
pub mod version_util;
pub mod workspace_apps;

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use ou_base_api::AuthResolver;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::{PgService, ReplicaReads};
use ou_security::{ClientIpResolver, ClusterKeyAuthorization, RateLimitStore};
use parking_lot::RwLock;
use serde_json::Value;
use sqlx::PgPool;

use crate::admin_configuration::AdminConfigSnapshot;
use crate::admin_log_level::DynamicLogLevelController;
use crate::certificates::{CertificateRows, EncryptionSecrets, PgCertificateRows};
use crate::clock::{system_clock, Clock};
use crate::custom_domain_allowed::{
    CustomDomainAllowedRateLimit, CustomDomainAllowedReader, CustomDomainAllowedState,
    CustomDomainLookup, PgCustomDomainLookup, CUSTOM_DOMAIN_ALLOWED_CACHE_ENTRIES,
};
use crate::health_actions::{MigrationRun, MigrationsRunner, ServerTestEmail, SessionConfirmation};
use crate::health_findings::{
    parse_self_heartbeat_host, HealthThresholds, PgInstallationHealthFindings,
};
use crate::ingress_certificates::IngressCertificatesState;
use crate::instance_capacity_read::queue_jobs_run_by;
use crate::master_admin_auth::{require_master_admin_or_api_key, require_master_admin_session};
use crate::probe_scheduling::PROBE_SCHEDULING_METRICS_KEY;
use crate::queue_health::QueueWorkers;
use crate::status_health::{
    InstallationHealthFindings, StatusHealthReader, STATUS_HEALTH_TIMEOUT_MS,
};

/// What the routes read, kept for the life of the app.
#[derive(Clone)]
pub struct AdminState {
    /// The ingress's certificates.
    pub ingress: IngressCertificatesState,
    /// The custom domains' answers.
    pub custom_domain_allowed: CustomDomainAllowedState,
    /// OneUptime Health's answer.
    pub status_health: Arc<StatusHealthReader>,
    /// Whether it is this state's own checks: [`Self::with_pg_installation_health`].
    is_status_health_own: bool,
    /// The cluster key the ingress's route takes.
    pub cluster_key: Arc<ClusterKeyAuthorization>,
    postgres: Option<PgPool>,
    read_replica: Option<ReplicaReads>,
    clickhouse: Option<Arc<ClickHouseClient>>,
    cache: Option<Arc<dyn CacheBackend>>,
    auth_resolver: Option<Arc<dyn AuthResolver>>,
    log_level: Arc<DynamicLogLevelController>,
    config_snapshot: Arc<AdminConfigSnapshot>,
    health_thresholds: HealthThresholds,
    monitored_queues: Vec<String>,
    queues_worked_here: Vec<String>,
    self_heartbeat_host: Option<String>,
    probe_scheduling_key: Arc<str>,
    /// What the Delivery page's counts are kept under in Valkey: "" for the
    /// Node release's keys, a test's own prefix otherwise.
    delivery_ledger_prefix: Arc<str>,
    clock: Clock,
    started_at: Instant,
    telemetry_env_endpoint_set: bool,
    host_checks: Arc<RwLock<HashMap<String, Value>>>,
    last_backup_run: Arc<RwLock<Option<Value>>>,
    /// What the last Network check found, kept for a day: in Valkey once one is
    /// attached, and in this process.
    network_check: network_check::NetworkCheckStore,
    /// How the Network check reaches each host: the server's outbound proxies.
    network_check_options: Arc<network_check::NetworkCheckOptions>,
    /// The server's settings the Network check builds its targets from.
    network_settings: Option<Arc<dyn network_targets::NetworkSettingsSource>>,
    /// What the last address check found, kept for a day: in Valkey once one is
    /// attached, and in this process.
    address_check: address_check::AddressCheckStore,
    /// How the address check opens `HTTP_PROTOCOL://HOST`: `None` until the
    /// server says, with the proofs only it answers.
    address_check_options: Option<Arc<address_check::AddressCheckOptions>>,
    app_version: Arc<str>,
    health_settings: HealthSettings,
    encryption: EncryptionSecrets,
    session_confirmation: Option<Arc<dyn SessionConfirmation>>,
    test_email: Option<Arc<dyn ServerTestEmail>>,
    record_service: Option<Arc<PgService>>,
    migrations_runner: Option<MigrationsRunner>,
    migration_run: MigrationRun,
    scheduled_jobs: Option<Arc<dyn scheduled_jobs::ScheduledJobsSource>>,
    updates: Option<Arc<dyn update_available::UpdateSource>>,
    license: Option<Arc<dyn enterprise_license::LicenseSource>>,
    extended_channels: Option<Arc<dyn extended_channels::ExtendedChannelSource>>,
    workspace_apps: Option<Arc<dyn workspace_apps::WorkspaceAppSource>>,
    server_setup: Option<Arc<dyn server_setup::ServerSetupSource>>,
    device_poll_capacity: Option<Arc<dyn global_probes_behind::DevicePollCapacitySource>>,
    process_registry_keys: process_registry::ProcessRegistryKeys,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// The live check of OneUptime Health running now, which the Admin
    /// Dashboard's concurrent asks share (`runLive`).
    live_answers: stored_answer::LiveAnswers,
}

/// What OneUptime Health reads of this server's settings (#14399).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthSettings {
    /// How this server was installed: its findings' fixes and guides are this install's.
    pub install_kind: ou_config::setup::InstallKind,
    /// Whether this is the Enterprise Edition, when the app says.
    pub is_enterprise_edition: Option<bool>,
    /// `DISABLE_UPDATE_CHECK`.
    pub is_update_check_disabled: bool,
    /// `SERVER_PRODUCTS`: the products switched off until an admin saves their own.
    pub server_products: String,
    /// `DISABLE_TELEMETRY_INGESTION`.
    pub is_telemetry_ingestion_stopped: bool,
    /// The chart's migrate Job, when the app does not run the migrations at boot.
    pub migrate_job: Option<health_findings::MigrateJob>,
    /// `APP_ROLE`: what this process serves, as Running processes names it.
    pub app_role: String,
    /// `GIT_SHA`: the commit this process's image was built from.
    pub git_sha: Option<String>,
    /// What this process read of its own settings as it started: the
    /// Environment configuration check reads it.
    pub runtime_config: runtime_config::RuntimeConfigFacts,
    /// HOST, HTTP_PROTOCOL, PROVISION_SSL, SSL_CERTIFICATE_FILE and the
    /// authorities of your own this server trusts: the TLS certificate check
    /// reads them.
    pub tls_certificates: tls_certificates::TlsCertificateSettings,
    /// How large PostgreSQL's volume is, where the install says it, and
    /// whether OneUptime reaches PostgreSQL through PgBouncer: the PostgreSQL
    /// health check reads them.
    pub postgres_health: postgres_health::PostgresHealthSettings,
    /// `CLICKHOUSE_CLUSTER_NAME`: the ClickHouse health check reads its
    /// system tables on every replica of it.
    pub clickhouse_cluster: String,
    /// `TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT`: the share of Valkey's
    /// memory from which this server refuses telemetry; 0 turns it off.
    pub telemetry_refused_from_percent: u64,
    /// `DISABLE_QUEUE_WORKERS=true`, or `RECEIVES_INGRESS_TRAFFIC=false`:
    /// workers apart from the app run the background jobs, which the
    /// Capacity page's Workers setting is worded for (`readQueueJobsRunBy`).
    pub are_queue_workers_off: bool,
    /// The critical queues this install leaves to critical workers of their
    /// own (`WORKER_QUEUES=-critical`, #12914): the Capacity page words their
    /// Workers setting as the critical workers'.
    pub critical_worker_queues: Vec<String>,
    /// Whether telemetry writers store the telemetry (`TELEMETRY_WRITER_URL`).
    pub has_telemetry_writers: bool,
    /// The Helm release, which its deployments are named after.
    pub release: Option<String>,
    /// How the server was installed, as the Capacity plan reads it: what the
    /// Helm chart told the app, or how `npm start` ran it (#12915).
    pub plan_install: capacity_plan::PlanInstall,
    /// `TRUSTED_PROXY_HOPS`: how many proxies in front of OneUptime it trusts
    /// to say a visitor's address, which Network & domains shows.
    pub trusted_proxy_hops: u32,
    /// `BILLING_ENABLED`: whether this server runs OneUptime Cloud billing
    /// (`IsBillingEnabled`), which disables self-hosted-only Monitor This OneUptime.
    pub is_billing_enabled: bool,
}

/// The cluster OneUptime's tables are on, unless `CLICKHOUSE_CLUSTER_NAME`
/// names another.
const DEFAULT_CLICKHOUSE_CLUSTER: &str = "oneuptime";

impl Default for HealthSettings {
    fn default() -> Self {
        Self {
            install_kind: ou_config::setup::InstallKind::Unknown,
            is_enterprise_edition: None,
            is_update_check_disabled: false,
            server_products: String::new(),
            is_telemetry_ingestion_stopped: false,
            migrate_job: None,
            app_role: String::new(),
            git_sha: None,
            runtime_config: runtime_config::RuntimeConfigFacts::default(),
            tls_certificates: tls_certificates::TlsCertificateSettings::default(),
            postgres_health: postgres_health::PostgresHealthSettings::default(),
            clickhouse_cluster: DEFAULT_CLICKHOUSE_CLUSTER.to_string(),
            telemetry_refused_from_percent: valkey_health::DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT,
            are_queue_workers_off: false,
            critical_worker_queues: Vec::new(),
            has_telemetry_writers: false,
            release: None,
            plan_install: capacity_plan::PlanInstall::default(),
            trusted_proxy_hops: 1,
            is_billing_enabled: false,
        }
    }
}

impl HealthSettings {
    /// The settings as `env` has them, on the edition `is_enterprise_edition` says.
    pub fn from_env(env: &EnvSource, is_enterprise_edition: bool) -> Self {
        let mut warnings = Vec::new();
        Self {
            install_kind: ou_config::setup::InstallKind::from_env(env),
            is_enterprise_edition: Some(is_enterprise_edition),
            is_update_check_disabled: env.parse_switch(
                "DISABLE_UPDATE_CHECK",
                false,
                false,
                &mut warnings,
            ),
            server_products: env.get("SERVER_PRODUCTS").unwrap_or_default().to_string(),
            is_telemetry_ingestion_stopped: env.parse_switch(
                "DISABLE_TELEMETRY_INGESTION",
                false,
                false,
                &mut warnings,
            ),
            migrate_job: health_findings::MigrateJob::from_env(env),
            app_role: env.get("APP_ROLE").unwrap_or_default().to_string(),
            git_sha: env.get_non_empty("GIT_SHA"),
            runtime_config: runtime_config::RuntimeConfigFacts::from_env(env),
            tls_certificates: tls_certificates::TlsCertificateSettings::from_env(env),
            postgres_health: postgres_health::PostgresHealthSettings::from_env(env),
            clickhouse_cluster: env
                .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
                .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER.to_string()),
            telemetry_refused_from_percent: env
                .get("TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT")
                .and_then(|percent| percent.trim().parse().ok())
                .unwrap_or(valkey_health::DEFAULT_TELEMETRY_REFUSED_FROM_PERCENT),
            are_queue_workers_off: env.parse_switch(
                "DISABLE_QUEUE_WORKERS",
                false,
                false,
                &mut warnings,
            ) || !env.parse_switch(
                "RECEIVES_INGRESS_TRAFFIC",
                true,
                false,
                &mut warnings,
            ),
            critical_worker_queues: capacity_plan::left_to_critical_workers(env),
            has_telemetry_writers: env.get_non_empty("TELEMETRY_WRITER_URL").is_some(),
            release: queue_health::release_name(env),
            plan_install: capacity_plan::PlanInstall::from_env(env),
            trusted_proxy_hops: u32::try_from(
                ou_security::client_ip::ClientIpResolver::from_env(env).trusted_proxy_hops,
            )
            .unwrap_or(u32::MAX),
            is_billing_enabled: env.parse_switch("BILLING_ENABLED", false, true, &mut warnings),
        }
    }

    /// Who works the queues on this install, as a process knows it that takes
    /// jobs from `worked_here`.
    fn queue_workers(&self, worked_here: &[String]) -> QueueWorkers {
        QueueWorkers {
            run_by: queue_jobs_run_by(&self.app_role, self.are_queue_workers_off),
            worked_here: worked_here.to_vec(),
            critical_queues: self.critical_worker_queues.clone(),
            release: self.release.clone(),
            has_telemetry_writers: self.has_telemetry_writers,
        }
    }
}

/// OneUptime Health's checks as this server's settings make them: the
/// evaluator the Admin Dashboard asks, for the Workers' record of what it
/// finds (`InstanceHealth:RecordFindings`, #14399) - the same checks,
/// thresholds and words, so the record says what the page says.
pub fn server_health_evaluator(
    pool: PgPool,
    env: &EnvSource,
    is_enterprise_edition: bool,
    clickhouse: Option<Arc<ClickHouseClient>>,
    cache: Option<Arc<dyn CacheBackend>>,
) -> PgInstallationHealthFindings {
    let settings = HealthSettings::from_env(env, is_enterprise_edition);
    let app_version = env.app_version();
    let mut evaluator = PgInstallationHealthFindings::new(pool)
        .with_thresholds(HealthThresholds::default())
        .with_monitored_queues(health_findings::MONITORED_QUEUES)
        .with_queue_workers(settings.queue_workers(&[]))
        .with_self_heartbeat_host(
            env.get_non_empty("SELF_HEARTBEAT_URL")
                .as_deref()
                .and_then(parse_self_heartbeat_host),
        )
        .with_install_kind(settings.install_kind)
        .with_enterprise_edition(settings.is_enterprise_edition)
        .with_app_version(&app_version)
        .with_migration_fix_on(health_findings::migration_fix_on(
            settings.install_kind,
            settings.migrate_job.as_ref(),
            &app_version,
        ))
        .with_runtime_config(
            settings.runtime_config.clone(),
            runtime_config::encryption_settings(env),
        )
        .with_tls_certificates(settings.tls_certificates.clone())
        .with_postgres_health(settings.postgres_health)
        .with_clickhouse_cluster(&settings.clickhouse_cluster)
        .with_telemetry_refused_from(settings.telemetry_refused_from_percent)
        .with_server_products(&settings.server_products);
    if let Some(clickhouse) = clickhouse {
        evaluator = evaluator.with_clickhouse(clickhouse);
    }
    if let Some(cache) = cache {
        evaluator = evaluator.with_cache(cache);
    }
    evaluator
}

impl fmt::Debug for AdminState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminState")
            .field("ingress", &self.ingress)
            .field("custom_domain_allowed", &self.custom_domain_allowed)
            .field("status_health", &self.status_health)
            .field("cluster_key", &self.cluster_key)
            .field("has_postgres", &self.postgres.is_some())
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .field("log_level", &self.log_level)
            .finish_non_exhaustive()
    }
}

/// What the app hands the routes.
#[derive(Debug, Clone)]
pub struct AdminSettings {
    /// `HOST`, as it is set: the primary host's certificate is its.
    pub host: String,
    /// `ENCRYPTION_SECRET`, and `ENCRYPTION_SECRET_PREVIOUS`: the keys the
    /// certificates' private keys are kept under.
    pub encryption: EncryptionSecrets,
}

/// The parts of [`AdminState`] that are not read from PostgreSQL.
#[derive(Debug, Clone)]
pub struct AdminServices {
    /// The cluster key the ingress's route takes: the app's own.
    pub cluster_key: Arc<ClusterKeyAuthorization>,
    /// The counter OneUptime's rate limits keep in Valkey, or `None` without
    /// one: then nothing is refused.
    pub rate_limit_store: Option<Arc<dyn RateLimitStore>>,
    /// The addresses requests come from, as the app's proxies tell them.
    pub client_ip: ClientIpResolver,
    /// OneUptime Health's findings, or `None` while this release does not
    /// work them out: then `/status/health` answers unknown.
    pub installation_health: Option<Arc<dyn InstallationHealthFindings>>,
}

impl AdminState {
    /// The routes' state over the database `pool` connects to.
    pub fn new(pool: PgPool, settings: AdminSettings, services: AdminServices) -> Self {
        let encryption = settings.encryption.clone();
        let rows: Arc<dyn CertificateRows> =
            Arc::new(PgCertificateRows::new(pool.clone(), settings.encryption));
        let lookup: Arc<dyn CustomDomainLookup> = Arc::new(PgCustomDomainLookup::new(pool.clone()));
        let mut state = Self::from_parts(rows, lookup, &settings.host, services, system_clock());
        state.postgres = Some(pool);
        state.encryption = encryption;
        state
    }

    /// The routes' state over `rows` and `lookup`, on `clock`.
    pub fn from_parts(
        rows: Arc<dyn CertificateRows>,
        lookup: Arc<dyn CustomDomainLookup>,
        host: &str,
        services: AdminServices,
        clock: Clock,
    ) -> Self {
        let default_env = EnvSource::new();
        Self {
            ingress: IngressCertificatesState {
                rows,
                host: Arc::from(host),
            },
            custom_domain_allowed: CustomDomainAllowedState {
                reader: Arc::new(CustomDomainAllowedReader::new(
                    lookup,
                    Arc::clone(&clock),
                    CUSTOM_DOMAIN_ALLOWED_CACHE_ENTRIES,
                )),
                rate_limit: Arc::new(CustomDomainAllowedRateLimit::new(
                    services.rate_limit_store,
                    Arc::clone(&clock),
                )),
                client_ip: services.client_ip,
            },
            status_health: Arc::new(StatusHealthReader::new(
                services.installation_health,
                Duration::from_millis(STATUS_HEALTH_TIMEOUT_MS),
                Arc::clone(&clock),
            )),
            is_status_health_own: false,
            cluster_key: services.cluster_key,
            postgres: None,
            read_replica: None,
            clickhouse: None,
            cache: None,
            auth_resolver: None,
            log_level: Arc::new(DynamicLogLevelController::default()),
            config_snapshot: Arc::new(AdminConfigSnapshot::from_env(&default_env)),
            health_thresholds: HealthThresholds::default(),
            monitored_queues: Vec::new(),
            queues_worked_here: Vec::new(),
            self_heartbeat_host: None,
            probe_scheduling_key: Arc::from(PROBE_SCHEDULING_METRICS_KEY),
            delivery_ledger_prefix: Arc::from(""),
            clock,
            started_at: Instant::now(),
            telemetry_env_endpoint_set: false,
            host_checks: Arc::new(RwLock::new(HashMap::new())),
            last_backup_run: Arc::new(RwLock::new(None)),
            network_check: network_check::NetworkCheckStore::new(None),
            network_check_options: Arc::new(network_check::NetworkCheckOptions::default()),
            network_settings: None,
            address_check: address_check::AddressCheckStore::new(None),
            address_check_options: None,
            app_version: Arc::from(ou_config::BUILD_VERSION),
            health_settings: HealthSettings::default(),
            encryption: EncryptionSecrets::new(String::new(), None),
            session_confirmation: None,
            test_email: None,
            record_service: None,
            migrations_runner: None,
            migration_run: MigrationRun::default(),
            scheduled_jobs: None,
            updates: None,
            license: None,
            extended_channels: None,
            workspace_apps: None,
            server_setup: None,
            device_poll_capacity: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            process_registry_keys: process_registry::ProcessRegistryKeys::default(),
            live_answers: stored_answer::LiveAnswers::default(),
        }
    }

    /// The release this server runs (`APP_VERSION`, else the crates' own):
    /// what OneUptime Health, the versions, processes and fleet pages and the
    /// support bundle say it is, and the version its database should be
    /// migrated to (#14399).
    pub fn with_app_version(mut self, version: impl Into<String>) -> Self {
        let version = version.into();
        let version = version.trim();
        if !version.is_empty() {
            self.app_version = Arc::from(version);
        }
        self
    }

    /// The release this server runs, as [`Self::with_app_version`] set it.
    pub fn app_version(&self) -> &str {
        &self.app_version
    }

    /// What OneUptime Health reads of this server's settings: how it was
    /// installed, its edition, and the settings its answer reports (#14399).
    pub fn with_health_settings(mut self, settings: HealthSettings) -> Self {
        self.health_settings = settings;
        self
    }

    /// The settings [`Self::with_health_settings`] set.
    pub fn health_settings(&self) -> &HealthSettings {
        &self.health_settings
    }

    /// The check that a master admin's own session confirmed it's theirs
    /// before OneUptime Health runs a fix (`MasterAdminAuthorization.
    /// assertSessionConfirmed`). Without it, every fix is refused: none runs
    /// unasked.
    pub fn with_session_confirmation(mut self, confirmation: Arc<dyn SessionConfirmation>) -> Self {
        self.session_confirmation = Some(confirmation);
        self
    }

    /// The check [`Self::with_session_confirmation`] set.
    pub(crate) fn session_confirmation(&self) -> Option<&Arc<dyn SessionConfirmation>> {
        self.session_confirmation.as_ref()
    }

    /// The server's test email, which OneUptime Health's "Send a test
    /// email" sends to the master admin who pressed it.
    pub fn with_test_email(mut self, test_email: Arc<dyn ServerTestEmail>) -> Self {
        self.test_email = Some(test_email);
        self
    }

    /// The test email [`Self::with_test_email`] set.
    pub(crate) fn test_email(&self) -> Option<&Arc<dyn ServerTestEmail>> {
        self.test_email.as_ref()
    }

    /// The service that makes the records of Monitor This OneUptime, with the hooks a person's
    /// records are made with.
    pub fn with_record_service(mut self, record_service: Arc<PgService>) -> Self {
        self.record_service = Some(record_service);
        self
    }

    /// The service [`Self::with_record_service`] set.
    pub(crate) fn record_service(&self) -> Option<&PgService> {
        self.record_service.as_deref()
    }

    /// The scheduled jobs of this process's worker, with the records of their
    /// runs: the Scheduled Jobs page and OneUptime Health read them. Without
    /// one, this process does not run the background jobs' code, and they say so.
    pub fn with_scheduled_jobs(
        mut self,
        jobs: Arc<dyn scheduled_jobs::ScheduledJobsSource>,
    ) -> Self {
        self.scheduled_jobs = Some(jobs);
        self
    }

    pub(crate) fn scheduled_jobs(&self) -> Option<&Arc<dyn scheduled_jobs::ScheduledJobsSource>> {
        self.scheduled_jobs.as_ref()
    }

    /// What the update check stored: OneUptime Health says from it what lies
    /// between this server's release and the latest. Without one, a newer
    /// release is said in the catalogue's words.
    pub fn with_update_source(mut self, updates: Arc<dyn update_available::UpdateSource>) -> Self {
        self.updates = Some(updates);
        self
    }

    /// The license the Enterprise module holds: OneUptime Health says when
    /// it expires, or has. Without one - the Community Edition - nothing is
    /// said of it.
    pub fn with_license_source(
        mut self,
        license: Arc<dyn enterprise_license::LicenseSource>,
    ) -> Self {
        self.license = Some(license);
        self
    }

    /// Which Enterprise features work now: OneUptime Health speaks of the
    /// custom channels only while they are active. Without it, none is, as on
    /// the Community Edition.
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// Where the server's WhatsApp and Telegram stand: OneUptime Health says
    /// when either fails. Without one, the check is not made.
    pub fn with_extended_channel_source(
        mut self,
        channels: Arc<dyn extended_channels::ExtendedChannelSource>,
    ) -> Self {
        self.extended_channels = Some(channels);
        self
    }

    /// Where the server's Slack and Microsoft Teams apps stand: OneUptime
    /// Health says each problem of either. Without one, the check is not made.
    pub fn with_workspace_app_source(
        mut self,
        apps: Arc<dyn workspace_apps::WorkspaceAppSource>,
    ) -> Self {
        self.workspace_apps = Some(apps);
        self
    }

    /// Where the server's setup checklist is read: OneUptime Health says
    /// each open step of it (`server-setup`). Without one, the check is not
    /// made.
    pub fn with_server_setup_source(
        mut self,
        setup: Arc<dyn server_setup::ServerSetupSource>,
    ) -> Self {
        self.server_setup = Some(setup);
        self
    }

    /// Where what a global probe behind on its network devices needs to keep
    /// up is read, as its page reads it: OneUptime Health's finding then says
    /// what to set. Without one, it says to raise the setting.
    pub fn with_device_poll_capacity_source(
        mut self,
        source: Arc<dyn global_probes_behind::DevicePollCapacitySource>,
    ) -> Self {
        self.device_poll_capacity = Some(source);
        self
    }

    pub(crate) fn device_poll_capacity_source(
        &self,
    ) -> Option<&Arc<dyn global_probes_behind::DevicePollCapacitySource>> {
        self.device_poll_capacity.as_ref()
    }

    /// Where the server's processes keep their record: the Node release's
    /// keys, or a test's own, so a test reads no process another one left.
    pub fn with_process_registry_keys(
        mut self,
        keys: process_registry::ProcessRegistryKeys,
    ) -> Self {
        self.process_registry_keys = keys;
        self
    }

    /// Where the server's processes keep their record.
    pub fn process_registry_keys(&self) -> &process_registry::ProcessRegistryKeys {
        &self.process_registry_keys
    }

    /// The pending migrations, run as a start of this server runs them:
    /// handed in only where this server applies them as it starts
    /// (`RUN_DATABASE_MIGRATIONS_ON_BOOT`). Without it, OneUptime Health's
    /// fix is the migrate Job's, and "Run the migrations again" is refused.
    pub fn with_migrations_runner(mut self, runner: MigrationsRunner) -> Self {
        self.migrations_runner = Some(runner);
        self
    }

    /// Whether this server applies the migrations as it starts.
    pub fn applies_migrations(&self) -> bool {
        self.migrations_runner.is_some()
    }

    /// The runner [`Self::with_migrations_runner`] set.
    pub(crate) fn migrations_runner(&self) -> Option<&MigrationsRunner> {
        self.migrations_runner.as_ref()
    }

    /// The run of the pending migrations a press started here, while it runs.
    pub fn migration_run(&self) -> &MigrationRun {
        &self.migration_run
    }

    /// `ENCRYPTION_SECRET`, and `ENCRYPTION_SECRET_PREVIOUS` while a rotation
    /// is under way, as this server runs with them.
    pub fn encryption_secrets(&self) -> &EncryptionSecrets {
        &self.encryption
    }

    /// Attaches an [`AuthResolver`] used to enforce master-admin authentication
    /// on all `/api/admin/*` routes.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.auth_resolver = Some(resolver);
        self
    }

    /// Attaches a ClickHouse client for live connectivity and disk-usage health checks.
    pub fn with_clickhouse(mut self, clickhouse: Arc<ClickHouseClient>) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Attaches a Valkey/cache backend for live health checks, raised log levels, and
    /// fleet probe-scheduling metrics.
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.network_check = self.network_check.with_cache(Arc::clone(&cache));
        self.address_check = self.address_check.with_cache(Arc::clone(&cache));
        self.cache = Some(cache);
        self
    }

    /// Attaches a redacted [`AdminConfigSnapshot`] (e.g. built from `EnvSource::from_process()`).
    pub fn with_config_snapshot(mut self, snapshot: AdminConfigSnapshot) -> Self {
        self.telemetry_env_endpoint_set = snapshot
            .rows
            .iter()
            .any(|r| r.name == "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT" && r.value.is_some());
        self.config_snapshot = Arc::new(snapshot);
        self
    }

    /// Attaches a custom [`DynamicLogLevelController`] (e.g. wired to a tracing reload handle).
    pub fn with_log_level_controller(mut self, controller: Arc<DynamicLogLevelController>) -> Self {
        self.log_level = controller;
        self
    }

    /// Replaces the [`StatusHealthReader`]'s underlying [`InstallationHealthFindings`].
    pub fn with_installation_health(
        mut self,
        findings: Arc<dyn InstallationHealthFindings>,
    ) -> Self {
        self.is_status_health_own = false;
        self.status_health = Arc::new(StatusHealthReader::new(
            Some(findings),
            Duration::from_millis(STATUS_HEALTH_TIMEOUT_MS),
            Arc::clone(&self.clock),
        ));
        self
    }

    /// Extracts and stores only the host name from `SELF_HEARTBEAT_URL` (never the
    /// secret URL itself) so `/api/admin/self-monitoring` and `/api/admin/health`
    /// can report external heartbeat status safely.
    pub fn with_self_heartbeat_url(mut self, url: Option<&str>) -> Self {
        self.self_heartbeat_host = url.and_then(parse_self_heartbeat_host);
        self
    }

    /// Configures the queues whose worker heartbeats are verified by installation health.
    pub fn with_monitored_queues<I, S>(mut self, queues: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.monitored_queues = queues.into_iter().map(Into::into).collect();
        self
    }

    /// The queues this process takes jobs from, for the fix of one that no
    /// server works or that the workers are behind on.
    pub fn with_queues_worked_here<I, S>(mut self, queues: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.queues_worked_here = queues.into_iter().map(Into::into).collect();
        self
    }

    /// Returns the extracted host from `SELF_HEARTBEAT_URL`, if configured.
    pub fn self_heartbeat_host(&self) -> Option<&str> {
        self.self_heartbeat_host.as_deref()
    }

    /// Has `GET /status/health` say what `GET /api/admin/health` finds, with `thresholds`: the
    /// checks this state makes with all it has when [`build_admin_router`] takes it, whatever was
    /// attached first.
    pub fn with_pg_installation_health(mut self, thresholds: HealthThresholds) -> Self {
        self.health_thresholds = thresholds;
        self.is_status_health_own = true;
        self
    }

    /// Makes [`Self::status_health`] of the checks this state makes, now that it has all they
    /// read. What was attached after it had been made was never asked, and the address said that
    /// all is well while OneUptime Health's page had something to fix.
    fn read_own_status_health(&mut self) {
        if !self.is_status_health_own {
            return;
        }
        if let Some(evaluator) = self.health_evaluator() {
            self.status_health = Arc::new(StatusHealthReader::new(
                Some(Arc::new(evaluator)),
                Duration::from_millis(STATUS_HEALTH_TIMEOUT_MS),
                Arc::clone(&self.clock),
            ));
        }
    }

    /// Overrides the Valkey key read by `GET /metrics/probe-scheduling` (for isolated tests).
    pub fn with_probe_scheduling_cache_key(mut self, key: impl Into<String>) -> Self {
        self.probe_scheduling_key = Arc::from(key.into());
        self
    }

    /// Reads the Delivery page's counts under keys that start with `prefix`
    /// (for isolated tests).
    pub fn with_delivery_ledger_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.delivery_ledger_prefix = Arc::from(prefix.into());
        self
    }

    /// The Delivery page's counts in the attached cache, if any.
    pub fn delivery_ledger(&self) -> Option<delivery_ledger::DeliveryLedger> {
        let cache = self.cache.clone()?;
        Some(delivery_ledger::DeliveryLedger::new(cache).with_prefix(&self.delivery_ledger_prefix))
    }

    /// Returns the attached PostgreSQL pool, if any.
    pub fn postgres_pool(&self) -> Option<&PgPool> {
        self.postgres.as_ref()
    }

    /// Attaches PostgreSQL's read replica (`DATABASE_READ_REPLICA_HOST`), when
    /// there is one: OneUptime Health and the support bundle say whether it
    /// answers, and where the reads it could serve went.
    pub fn with_read_replica(mut self, replica: Option<ReplicaReads>) -> Self {
        self.read_replica = replica;
        self
    }

    /// Returns PostgreSQL's read replica, if there is one.
    pub(crate) fn read_replica(&self) -> Option<&ReplicaReads> {
        self.read_replica.as_ref()
    }

    /// Returns the attached ClickHouse client, if any.
    pub fn clickhouse_client(&self) -> Option<&Arc<ClickHouseClient>> {
        self.clickhouse.as_ref()
    }

    /// Returns the attached redacted configuration snapshot.
    pub fn config_snapshot(&self) -> &Arc<AdminConfigSnapshot> {
        &self.config_snapshot
    }

    pub(crate) fn record_host_check(&self, source: &str, report: Value) {
        self.host_checks.write().insert(source.to_string(), report);
    }

    pub(crate) fn forget_host_check(&self, source: &str) -> bool {
        self.host_checks.write().remove(source).is_some()
    }

    pub(crate) fn set_last_backup_run(&self, run: Value) {
        *self.last_backup_run.write() = Some(run);
    }

    pub(crate) fn last_backup_run(&self) -> Option<Value> {
        self.last_backup_run.read().clone()
    }

    /// What the last Network check found, kept for a day.
    pub fn network_check_store(&self) -> &network_check::NetworkCheckStore {
        &self.network_check
    }

    /// How the Network check reaches each host.
    pub fn network_check_options(&self) -> &Arc<network_check::NetworkCheckOptions> {
        &self.network_check_options
    }

    /// The server's settings the Network check builds its targets from, if attached.
    pub fn network_settings(&self) -> Option<&Arc<dyn network_targets::NetworkSettingsSource>> {
        self.network_settings.as_ref()
    }

    /// Reaches each host the Network check asks about as `options` say: the
    /// server's outbound proxies, read from its environment.
    pub fn with_network_check_options(
        mut self,
        options: network_check::NetworkCheckOptions,
    ) -> Self {
        self.network_check_options = Arc::new(options);
        self
    }

    /// Reads the server's settings the Network check builds its targets from
    /// (the Workers' reader of the server's sending settings).
    pub fn with_network_settings(
        mut self,
        source: Arc<dyn network_targets::NetworkSettingsSource>,
    ) -> Self {
        self.network_settings = Some(source);
        self
    }

    /// Keeps the last Network check under `key`: a test's own.
    pub fn with_network_check_key(mut self, key: &str) -> Self {
        self.network_check = self.network_check.with_key(key);
        self
    }

    /// What the last address check found, kept for a day.
    pub fn address_check_store(&self) -> &address_check::AddressCheckStore {
        &self.address_check
    }

    /// How the address check opens `HTTP_PROTOCOL://HOST`, once the server said.
    pub fn address_check_options(&self) -> Option<&Arc<address_check::AddressCheckOptions>> {
        self.address_check_options.as_ref()
    }

    /// Opens `HTTP_PROTOCOL://HOST` as `options` say: the server's protocol and
    /// host, with the proofs only this installation answers.
    pub fn with_address_check_options(
        mut self,
        options: address_check::AddressCheckOptions,
    ) -> Self {
        self.address_check_options = Some(Arc::new(options));
        self
    }

    /// Keeps the last address check under `key`: a test's own.
    pub fn with_address_check_key(mut self, key: &str) -> Self {
        self.address_check = self.address_check.with_key(key);
        self
    }

    /// Returns the attached Valkey/cache backend, if any.
    pub fn cache_backend(&self) -> Option<&Arc<dyn CacheBackend>> {
        self.cache.as_ref()
    }

    /// The live check of OneUptime Health running now, if any, which
    /// concurrent asks share.
    pub fn live_answers(&self) -> &stored_answer::LiveAnswers {
        &self.live_answers
    }

    /// Returns the attached [`AuthResolver`], if any.
    pub fn auth_resolver(&self) -> Option<&Arc<dyn AuthResolver>> {
        self.auth_resolver.as_ref()
    }

    /// Returns the dynamic tracing log-level controller.
    pub fn log_level(&self) -> &Arc<DynamicLogLevelController> {
        &self.log_level
    }

    /// Builds a [`PgInstallationHealthFindings`] evaluator from the state's attached datastores.
    pub fn health_evaluator(&self) -> Option<PgInstallationHealthFindings> {
        let pool = self.postgres.clone()?;
        let mut eval = PgInstallationHealthFindings::new(pool)
            // What this process's last Network check found, when Valkey does not say.
            .with_network_check_store(self.network_check.clone())
            .with_thresholds(self.health_thresholds.clone())
            .with_monitored_queues(self.monitored_queues.clone())
            .with_queue_workers(self.health_settings.queue_workers(&self.queues_worked_here))
            .with_self_heartbeat_host(self.self_heartbeat_host.clone())
            .with_install_kind(self.health_settings.install_kind)
            .with_enterprise_edition(self.health_settings.is_enterprise_edition)
            .with_app_version(&self.app_version)
            .with_migration_fix_on(health_findings::migration_fix_on(
                self.health_settings.install_kind,
                self.health_settings.migrate_job.as_ref(),
                &self.app_version,
            ))
            .with_applies_migrations(self.applies_migrations())
            .with_runtime_config(
                self.health_settings.runtime_config.clone(),
                ou_config::setup::EncryptionSettings {
                    secret: self.encryption.current().to_string(),
                    previous: self.encryption.previous().map(str::to_string),
                    allow_mismatch: false,
                    is_insecure: self
                        .health_settings
                        .runtime_config
                        .is_encryption_secret_shipped,
                },
            )
            .with_tls_certificates(self.health_settings.tls_certificates.clone())
            .with_postgres_health(self.health_settings.postgres_health)
            .with_clickhouse_cluster(&self.health_settings.clickhouse_cluster)
            .with_telemetry_refused_from(self.health_settings.telemetry_refused_from_percent)
            .with_server_products(&self.health_settings.server_products)
            .with_scheduled_jobs(self.scheduled_jobs.clone())
            .with_update_source(self.updates.clone())
            .with_license_source(self.license.clone())
            .with_enterprise_features(Arc::clone(&self.enterprise_features))
            .with_extended_channel_source(self.extended_channels.clone())
            .with_workspace_app_source(self.workspace_apps.clone())
            .with_server_setup_source(self.server_setup.clone())
            .with_device_poll_capacity(self.device_poll_capacity.clone())
            .with_probe_scheduling_key(self.probe_scheduling_cache_key())
            .with_process_registry_keys(self.process_registry_keys.clone())
            .with_read_replica(self.read_replica.clone())
            .with_address_check_store(self.address_check.clone());
        if let Some(ref ch) = self.clickhouse {
            eval = eval.with_clickhouse(Arc::clone(ch));
        }
        if let Some(ref cache) = self.cache {
            eval = eval.with_cache(Arc::clone(cache));
        }
        Some(eval)
    }

    /// Returns the Valkey key for probe scheduling fleet metrics.
    pub fn probe_scheduling_cache_key(&self) -> &str {
        &self.probe_scheduling_key
    }

    /// Seconds elapsed since this [`AdminState`] was constructed.
    pub fn uptime_seconds(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Returns `(is_environment_endpoint_set, is_telemetry_ingestion_disabled)`.
    pub(crate) fn telemetry_flags(&self) -> (bool, bool) {
        (
            self.telemetry_env_endpoint_set,
            self.health_settings.is_telemetry_ingestion_stopped,
        )
    }
}

/// Node's `ClusterKeyAuthorization.isAuthorizedServiceMiddleware`: the request
/// names this installation's cluster key in its header, or is refused before
/// its route reads it.
async fn require_cluster_key(
    State(state): State<AdminState>,
    request: Request,
    next: Next,
) -> Response {
    Arc::clone(&state.cluster_key)
        .authorize_request(request, next)
        .await
}

/// The routes, at the paths the Node app serves them.
pub fn build_admin_router(mut state: AdminState) -> Router {
    state.read_own_status_health();
    let cluster_key_only = Router::new()
        .route(
            "/api/ingress/certificates",
            post(ingress_certificates::handle),
        )
        .route(
            "/api/admin/health/backup-run",
            post(admin_health_routes::handle_post_backup_run),
        )
        .route(
            "/api/admin/health/host-checks",
            post(admin_health_routes::handle_post_host_checks),
        )
        .route(
            "/api/admin/health/address-check",
            post(admin_health_routes::handle_post_address_check),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_cluster_key,
        ));

    // Dual-auth paths: GET accepts master admin session or master API key;
    // POST accepts the installation's cluster key (`Doctor.js`, `SupportBundle.js`, `ou-ops`).
    let doctor_route = get(admin_health::handle_get_doctor)
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_master_admin_or_api_key,
        ))
        .merge(post(admin_health::handle_post_doctor).route_layer(
            axum::middleware::from_fn_with_state(state.clone(), require_cluster_key),
        ));

    let support_bundle_route = get(admin_health_routes::handle_support_bundle)
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_master_admin_or_api_key,
        ))
        .merge(
            post(admin_health_routes::handle_support_bundle).route_layer(
                axum::middleware::from_fn_with_state(state.clone(), require_cluster_key),
            ),
        );

    let admin_health_or_api_key_routes = Router::new()
        .route("/api/admin/health", get(admin_health::handle_get_health))
        .route(
            "/api/admin/health/clickhouse-capacity",
            get(admin_health_routes::handle_get_clickhouse_capacity),
        )
        .route(
            "/api/admin/health/instance-health-logs",
            get(admin_health_routes::handle_get_instance_health_logs),
        )
        .route(
            "/api/admin/health/logs",
            get(admin_health_routes::handle_get_logs),
        )
        .route(
            "/api/admin/health/migrations",
            get(admin_health_routes::handle_get_migrations),
        )
        .route(
            "/api/admin/health/findings-history",
            get(admin_health_routes::handle_get_findings_history),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_master_admin_or_api_key,
        ));

    let admin_session_routes = Router::new()
        .route(
            "/api/admin/log-level",
            get(admin_log_level::handle_get).post(admin_log_level::handle_post),
        )
        .route(
            "/api/admin/log-level/end",
            post(admin_log_level::handle_post_end),
        )
        .route(
            "/api/admin/configuration",
            get(admin_configuration::handle_get),
        )
        .route(
            "/api/admin/self-monitoring",
            get(admin_self_monitoring::handle_get).post(admin_self_monitoring::handle_post),
        )
        .route(
            "/api/admin/health/capacity",
            get(admin_health_routes::handle_get_capacity),
        )
        .route(
            "/api/admin/health/capacity/plan",
            get(admin_health_routes::handle_get_capacity_plan),
        )
        .route(
            "/api/admin/health/fleet",
            get(admin_health_routes::handle_get_fleet),
        )
        .route(
            "/api/admin/health/probe-replicas",
            get(admin_health_routes::handle_get_probe_replicas),
        )
        .route(
            "/api/admin/health/versions",
            get(admin_health_routes::handle_get_versions),
        )
        .route(
            "/api/admin/health/running-processes",
            get(admin_health_routes::handle_get_running_processes),
        )
        .route(
            "/api/admin/health/processes",
            get(admin_health_routes::handle_get_processes),
        )
        .route(
            "/api/admin/health/job-failures",
            get(admin_health_routes::handle_get_job_failures),
        )
        .route(
            "/api/admin/health/queue-failures",
            get(admin_health_routes::handle_get_queue_failures),
        )
        .route(
            "/api/admin/health/queues/{queue_name}/failed-jobs/retry",
            post(admin_health_routes::handle_post_queue_failed_jobs_retry),
        )
        .route(
            "/api/admin/health/queues/{queue_name}/failed-jobs/discard",
            post(admin_health_routes::handle_post_queue_failed_jobs_discard),
        )
        .route(
            "/api/admin/health/delivery",
            get(admin_health_routes::handle_get_delivery),
        )
        .route(
            "/api/admin/health/receiving",
            get(admin_health_routes::handle_get_receiving),
        )
        .route(
            "/api/admin/health/network",
            get(admin_health_routes::handle_get_network)
                .post(admin_health_routes::handle_post_network),
        )
        .route(
            "/api/admin/health/clickhouse-mutations",
            get(admin_health_routes::handle_get_clickhouse_mutations),
        )
        .route(
            "/api/admin/health/postgres-lock-waits",
            get(admin_health_routes::handle_get_postgres_lock_waits),
        )
        .route(
            "/api/admin/health/scheduled-jobs",
            get(admin_health_routes::handle_get_scheduled_jobs),
        )
        .route(
            "/api/admin/health/visitor-addresses",
            get(admin_health_routes::handle_get_visitor_addresses),
        )
        .route(
            "/api/admin/health/actions/{kind}",
            post(admin_health_routes::handle_post_health_action),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_master_admin_session,
        ));

    Router::new()
        .route(
            "/api/status-page/custom-domain-allowed",
            get(custom_domain_allowed::handle),
        )
        .route("/status/health", get(status_health::handle))
        .route("/metrics/probe-scheduling", get(probe_scheduling::handle))
        .route("/api/admin/health/doctor", doctor_route)
        .route("/api/admin/health/support-bundle", support_bundle_route)
        .merge(cluster_key_only)
        .merge(admin_health_or_api_key_routes)
        .merge(admin_session_routes)
        .with_state(state)
}
