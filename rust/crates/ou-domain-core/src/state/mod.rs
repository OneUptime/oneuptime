//! Storage traits, external provider traits, domain models, and in-memory
//! test implementations (behind the `testkit` feature) for `ou-domain-core`.

#[cfg(any(test, feature = "testkit"))]
mod in_memory_core;
#[cfg(any(test, feature = "testkit"))]
mod in_memory_infra;
mod providers;
mod records_core;
mod records_infra;
mod traits;

#[cfg(any(test, feature = "testkit"))]
pub use in_memory_core::InMemoryCoreStore;
pub use providers::*;
pub use records_core::*;
pub use records_infra::*;
pub use traits::*;

use crate::billing_projects::BalanceRechargesRelay;
#[cfg(any(test, feature = "testkit"))]
use crate::cloud_parity::to_stored_cloud_added_metrics;
use crate::cloud_parity::{
    build_azure_stream_state, iso_millis, normalize_cloud_provider, rotate_cloud_stream_key_hashes,
    CloudAddedMetric, CloudResourceMetricsContext, CloudResourceSibling, StreamKeyRotationOutcome,
    AZURE_ONLY_STREAMING_MESSAGE,
};
use crate::custom_domain_certificates::reach::DnsLookup;
use crate::custom_domain_certificates::CustomDomainServices;
use crate::custom_domains::{LiveDnsResolver, LiveDomainVerifier};
use crate::github::LiveGitHubClient;
use crate::live_clients::{LiveCloudConnectionClient, LiveControllerProber};
use crate::monitor_uptime::{Span, StatusPeriod};
#[cfg(any(test, feature = "testkit"))]
use crate::not_served::NotServed;
#[cfg(any(test, feature = "testkit"))]
use crate::reauthentication::InMemoryReauthenticationStore;
use crate::reauthentication::{CacheReauthenticationStore, ReauthenticationStore};
use crate::server_config::SendingEnvironment;
#[cfg(any(test, feature = "testkit"))]
use crate::welcome_checklist::apply_welcome_checklist_mutation;
use crate::DomainError;
use async_trait::async_trait;
#[cfg(any(test, feature = "testkit"))]
use ou_auth::account_mail::InMemoryAccountMailer;
use ou_auth::account_mail::{AccountMailer, UndeliveredAccountMailer};
use ou_auth::after_answer::AfterAnswer;
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
#[cfg(any(test, feature = "testkit"))]
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::passkeys::{CacheChallengeStore, ChallengeStore};
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::request_origin::{EmailReader, RequestOriginReader};
use ou_auth::server_sending::{NoSeatLimit, SeatLimitChecker};
use ou_auth::store::IdentityStore;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_base_api::AuthResolver;
use ou_billing::{BillingProvider, BillingService, BillingSettings, SubscriptionPlans};
#[cfg(any(test, feature = "testkit"))]
use ou_cache::LocalCacheBackend;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
/// Whether an Enterprise Edition feature works now (Node's
/// `EnterpriseEdition.isFeatureActive`), and the Community Edition's answer,
/// no: kept in `ou-db-pg`, where the workers and OneUptime Health ask it too.
pub use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::server_products::{
    parse_server_products_settings, switchable_products, ProductKey, ServerProductsSettings,
};
use ou_db_pg::{
    AuditEvent, AuditUpdate, InteractionProps, PermissionRefreshRelay, PlanType,
    SignInSettingsClearedAudit,
};
#[cfg(any(test, feature = "testkit"))]
use ou_security::InMemoryRateLimitStore;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, Clock, IdentityRateLimit, IdentityRateLimitConfig,
    SystemClock, VerificationCodeRateLimit, VerificationCodeRateLimitConfig,
};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Runtime configuration for `ou-domain-core`: a server's is read from its
/// environment ([`CoreDomainConfig::for_server`]); the default holds test
/// values. Its `Debug` output leaves the secrets out, so a configuration (or
/// the state holding one) written to a log by mistake never puts them there.
#[derive(Clone)]
pub struct CoreDomainConfig {
    /// Encryption secret used to derive keyed HMAC digests (verification codes, API keys, etc.).
    pub encryption_secret: String,
    /// The secret `ENCRYPTION_SECRET` was before it was rotated, while it is
    /// (`ENCRYPTION_SECRET_PREVIOUS`, as Node's `PreviousEncryptionSecret`
    /// reads it): a credential hashed with it before the rotation is checked
    /// with it too.
    pub previous_encryption_secret: Option<String>,
    /// The GitHub App's webhook secret (`GITHUB_APP_WEBHOOK_SECRET`).
    pub github_webhook_secret: Option<String>,
    /// Comma-separated IP whitelist from `IP_WHITELIST`.
    pub ip_whitelist_csv: String,
    /// CNAME target for StatusPage custom domains (empty disables custom domains).
    pub status_page_cname_record: String,
    /// CNAME target for Dashboard custom domains (empty disables custom domains).
    pub dashboard_cname_record: String,
    /// CNAME target for Form custom domains (empty disables custom domains).
    pub form_cname_record: String,
    /// Expiry window in minutes for 6-digit notification verification codes (default 15).
    pub verification_code_expiry_minutes: i64,
    /// Maximum wrong attempts before burning a verification challenge (default 5).
    pub verification_max_attempts: u32,
    /// Resend cooldown in seconds for notification verification codes (default 60).
    pub verification_resend_cooldown_seconds: i64,
    /// How many active monitors the Free plan includes
    /// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`, default 10).
    pub free_plan_active_monitor_limit: u64,
    /// Whether billing is enabled on this installation.
    pub billing_enabled: bool,
    /// Whether outbound data-source / MDM probes block private RFC1918 networks
    /// (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`). OneUptime Cloud (`billing_enabled`) always blocks
    /// them regardless of this switch.
    pub data_source_block_private_addresses: bool,
    /// The server's version (`APP_VERSION`).
    pub server_version: String,
    /// The host the server is reached at (`HOST`): the WebAuthn relying
    /// party's ID, and where the links the server hands out point.
    pub host: String,
    /// The protocol it is reached with (`HTTP_PROTOCOL`).
    pub http_protocol: HttpProtocol,
    /// `DISABLE_UPDATE_CHECK`: the daily update check does not run.
    pub update_check_disabled: bool,
    /// The release channel the installation follows (`UPDATE_CHANNEL`).
    pub update_channel: ou_workers::update_check::ReleaseChannel,
    /// The Slack app the server runs with (`SLACK_APP_*`), which the server
    /// setup checklist's Slack and Microsoft Teams row says the state of.
    pub slack_app: ou_notifications::workspace_app_health::SlackAppSettings,
    /// The Microsoft Teams app the server runs with (`MICROSOFT_TEAMS_APP_*`).
    pub microsoft_teams_app: ou_notifications::workspace_app_health::MicrosoftTeamsAppSettings,
    /// How the server was installed (`getServerInstallKind`): the setup
    /// checklist's Backups step opens the steps it can run.
    pub install_kind: ou_config::setup::InstallKind,
    /// What `VAPID_PUBLIC_KEY` and `VAPID_PRIVATE_KEY` hold: the setup
    /// checklist's browser push row says whether browsers can be pushed to.
    pub browser_push_keys: BrowserPushKeys,
    /// `HOST`, `HTTP_PROTOCOL` and the certificates the server serves and
    /// trusts: the setup checklist's HTTPS row reads the certificate people
    /// get at `HOST` (#12970).
    pub tls_certificates: ou_admin::tls_certificates::TlsCertificateSettings,
    /// What is wrong with `GLOBAL_TWILIO_CALL_VOICE` (#11064) and
    /// `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` (#11462), by the
    /// variable's name: the setup checklist says each beside SMS and calls.
    pub call_voice_problems: Vec<String>,
    /// What the Admin Dashboard is told of the email settings and the Twilio account that
    /// environment variables set.
    pub sending_environment: SendingEnvironment,
    /// Webhook URL invoked when a self-hosted OneUptime install registers
    /// (`OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL`, `#14695`).
    pub open_source_deployment_webhook_url: Option<String>,
    /// Operator Slack incoming webhooks (`NOTIFICATION_SLACK_WEBHOOK_ON_*`, #14691).
    pub operator_slack: ou_notifications::operator_slack::OperatorSlackWebhooks,
}

/// What `VAPID_PUBLIC_KEY` and `VAPID_PRIVATE_KEY` hold (Node's
/// `VapidKeys.readEnvironment`, #12843): both, and the server pushes to
/// browsers with that pair; neither, and it pushes with the installation's
/// own pair, kept in `InstanceVapidKey`; or one without the other, and
/// browser push stays off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BrowserPushKeys {
    /// Both keys are set.
    Both,
    /// Neither is set.
    #[default]
    Neither,
    /// One is set without the other.
    One,
}

impl BrowserPushKeys {
    /// The keys `env` sets, without the whitespace around them.
    pub fn from_env(env: &EnvSource) -> Self {
        let is_set = |name: &str| env.get(name).is_some_and(|value| !value.trim().is_empty());
        match (is_set("VAPID_PUBLIC_KEY"), is_set("VAPID_PRIVATE_KEY")) {
            (true, true) => Self::Both,
            (false, false) => Self::Neither,
            _ => Self::One,
        }
    }
}

impl CoreDomainConfig {
    /// A value a column keeps encrypted at rest, as its readers see it: decrypted, or as it is
    /// where it was stored before its column was kept encrypted. `None` when it is blank, or
    /// cannot be read with this server's secrets.
    pub fn read_stored_value(&self, stored: &str) -> Option<String> {
        ou_crypto::read_stored_value(
            stored.trim(),
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .filter(|read| !read.trim().is_empty())
    }
}

impl std::fmt::Debug for CoreDomainConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        const REDACTED: &str = "<redacted>";
        f.debug_struct("CoreDomainConfig")
            .field("encryption_secret", &REDACTED)
            .field(
                "previous_encryption_secret",
                &self.previous_encryption_secret.as_ref().map(|_| REDACTED),
            )
            .field(
                "github_webhook_secret",
                &self.github_webhook_secret.as_ref().map(|_| REDACTED),
            )
            .field("ip_whitelist_csv", &self.ip_whitelist_csv)
            .field("status_page_cname_record", &self.status_page_cname_record)
            .field("dashboard_cname_record", &self.dashboard_cname_record)
            .field("form_cname_record", &self.form_cname_record)
            .field(
                "verification_code_expiry_minutes",
                &self.verification_code_expiry_minutes,
            )
            .field("verification_max_attempts", &self.verification_max_attempts)
            .field(
                "verification_resend_cooldown_seconds",
                &self.verification_resend_cooldown_seconds,
            )
            .field(
                "free_plan_active_monitor_limit",
                &self.free_plan_active_monitor_limit,
            )
            .field("billing_enabled", &self.billing_enabled)
            .field(
                "data_source_block_private_addresses",
                &self.data_source_block_private_addresses,
            )
            .field("server_version", &self.server_version)
            .field("host", &self.host)
            .field("http_protocol", &self.http_protocol)
            .field("update_check_disabled", &self.update_check_disabled)
            .field("update_channel", &self.update_channel)
            .field("slack_app", &self.slack_app)
            .field("microsoft_teams_app", &self.microsoft_teams_app)
            .field("install_kind", &self.install_kind)
            .field("browser_push_keys", &self.browser_push_keys)
            .field("tls_certificates", &self.tls_certificates)
            .field("call_voice_problems", &self.call_voice_problems)
            .field("sending_environment", &self.sending_environment)
            .field(
                "open_source_deployment_webhook_url",
                &self
                    .open_source_deployment_webhook_url
                    .as_ref()
                    .map(|_| REDACTED),
            )
            .field("operator_slack", &self.operator_slack)
            .finish()
    }
}

impl Default for CoreDomainConfig {
    fn default() -> Self {
        Self {
            encryption_secret: "test-domain-core-encryption-secret-32-bytes".to_string(),
            previous_encryption_secret: None,
            github_webhook_secret: Some("test-github-webhook-secret".to_string()),
            ip_whitelist_csv: String::new(),
            status_page_cname_record: "statuspage.oneuptime.test".to_string(),
            dashboard_cname_record: "dashboard.oneuptime.test".to_string(),
            form_cname_record: "form.oneuptime.test".to_string(),
            verification_code_expiry_minutes: 15,
            verification_max_attempts: 5,
            verification_resend_cooldown_seconds: 60,
            free_plan_active_monitor_limit: 10,
            billing_enabled: true,
            data_source_block_private_addresses: false,
            server_version: "18.7.0".to_string(),
            host: "localhost".to_string(),
            http_protocol: HttpProtocol::Http,
            update_check_disabled: false,
            update_channel: ou_workers::update_check::ReleaseChannel::Release,
            slack_app: ou_notifications::workspace_app_health::SlackAppSettings::default(),
            microsoft_teams_app:
                ou_notifications::workspace_app_health::MicrosoftTeamsAppSettings::default(),
            install_kind: ou_config::setup::InstallKind::Unknown,
            browser_push_keys: BrowserPushKeys::Neither,
            tls_certificates: ou_admin::tls_certificates::TlsCertificateSettings::default(),
            call_voice_problems: Vec::new(),
            sending_environment: SendingEnvironment::from_env(&EnvSource::new(), true),
            open_source_deployment_webhook_url: None,
            operator_slack: ou_notifications::operator_slack::OperatorSlackWebhooks::default(),
        }
    }
}

// ============================================================================
// Per-Monitor State Change Lock
// ============================================================================

/// How many monitors' locks the in-process lock keeps at once, should no
/// Valkey be configured.
#[cfg(any(test, feature = "testkit"))]
const MONITOR_LOCKS_KEPT: u64 = 100_000;

/// The monitor type a person sets by hand: the one Node's active monitor
/// limit leaves out (`ActiveMonitorLimit`).
pub(crate) const MANUAL_MONITOR_TYPE: &str = "Manual";

/// GitHub App OAuth & API credentials read from the environment (`GITHUB_APP_*`).
#[derive(Clone, Default)]
pub struct GitHubAppConfig {
    /// GitHub App numeric ID (`GITHUB_APP_ID`).
    pub app_id: Option<String>,
    /// GitHub App display/slug name (`GITHUB_APP_NAME`).
    pub app_name: Option<String>,
    /// GitHub App OAuth client ID (`GITHUB_APP_CLIENT_ID`).
    pub client_id: Option<String>,
    /// GitHub App OAuth client secret (`GITHUB_APP_CLIENT_SECRET`).
    pub client_secret: Option<String>,
    /// GitHub App RSA private key PEM or base64-encoded PEM (`GITHUB_APP_PRIVATE_KEY`).
    pub private_key: Option<String>,
}

impl std::fmt::Debug for GitHubAppConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubAppConfig")
            .field("app_id", &self.app_id)
            .field("app_name", &self.app_name)
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .field(
                "private_key",
                &self.private_key.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl GitHubAppConfig {
    /// Reads `GITHUB_APP_*` credentials from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            app_id: env.get_non_empty("GITHUB_APP_ID"),
            app_name: env.get_non_empty("GITHUB_APP_NAME"),
            client_id: env.get_non_empty("GITHUB_APP_CLIENT_ID"),
            client_secret: env.get_non_empty("GITHUB_APP_CLIENT_SECRET"),
            private_key: env.get_non_empty("GITHUB_APP_PRIVATE_KEY"),
        }
    }
}

/// The Enterprise Edition feature where a master admin points Help's items -
/// Give feedback among them - at the server's own team (Node's
/// `EnterpriseFeature.HelpAndSupport`, as a license names it).
pub use ou_db_pg::enterprise_features::HELP_AND_SUPPORT_FEATURE;

/// Shared runtime state injected into all Wave 1 & Wave 2 Axum handlers.
pub struct CoreDomainState {
    /// Core runtime configuration.
    pub config: CoreDomainConfig,
    /// Authentication & tenant resolver (`ou-base-api`).
    pub auth: Arc<dyn AuthResolver>,
    /// Persistence backend (`CoreStore`).
    pub store: Arc<dyn CoreStore>,
    /// Clock for verification expiries, cooldowns, and timestamps.
    pub clock: Arc<dyn Clock>,
    /// DNS TXT verification provider.
    pub domain_verifier: Arc<dyn DomainVerifier>,
    /// What the Custom Domains routes check, order and reissue certificates with, shared with
    /// the certificate jobs' steps. `None` on a state without a database.
    pub custom_domains: Option<CustomDomainServices>,
    /// Where the host names that monitors check are looked up. With `None`, as on a state with
    /// in-memory providers, each stands for itself only.
    pub dns: Option<Arc<dyn DnsLookup>>,
    /// AI monitor query converter.
    pub ai_converter: Arc<dyn AiQueryConverter>,
    /// Probe notification dispatcher.
    pub probe_notifier: Arc<dyn ProbeNotifier>,
    /// GitHub App OAuth & installation client.
    pub github_client: Arc<dyn GitHubClient>,
    /// How the emails about an account - a password link - reach its
    /// mailbox. Nothing is delivered until a deployment wires its delivery.
    pub account_mailer: Arc<dyn AccountMailer>,
    /// The Outage Notifications card's tests: its Send Test and an alert
    /// destination's. Refused until a deployment wires the server's senders.
    pub server_alert_tests: Arc<dyn ou_workers::executors::server_alert_test::ServerAlertTests>,
    /// Network controller prober.
    pub controller_prober: Arc<dyn ControllerProber>,
    /// Cloud connection & Resource AI Agent client.
    pub cloud_client: Arc<dyn CloudConnectionClient>,
    /// Payment provider (`ou-billing`) for plan changes, trials, and invoices.
    pub billing_provider: Option<Arc<dyn BillingProvider>>,
    /// Charges a project for its balances because somebody asked for it.
    pub balance_recharges: BalanceRechargesRelay,
    /// What the Enterprise Edition's marketplace billing does when a project's billing changes
    /// here (Node's `EnterpriseEdition.getProjectBillingHooks`): told of a marketplace-billed
    /// project's plan change. None on the Community Edition, where nothing is told.
    pub project_billing_hooks: Option<Arc<dyn crate::billing_projects::ProjectBillingHooks>>,
    /// Configured subscription plans (`SUBSCRIPTION_PLAN_*`).
    pub subscription_plans: SubscriptionPlans,
    /// Shared cache (Valkey or in-process) for auto-recharge cooldowns, certificate
    /// order failures/throttling, two-factor wrong-code resets, and webhook deduplication.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Atomic cache handle paired with [`Self::cache`], in which the probes' status
    /// (`#14074`) is, in the hashes the probe ingest and Node write there.
    pub atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
    /// Optional ClickHouse client for log sessions & Meraki appliance traffic (`#14156`, `#14157`).
    pub clickhouse: Option<Arc<ClickHouseClient>>,
    /// GitHub App OAuth & API credentials (`GITHUB_APP_*`).
    pub github_app: GitHubAppConfig,
    /// What Code does with a GitHub webhook about a conversation, a pull request or its CI.
    /// None until a deployment wires it: such an event is then answered as not served.
    pub code_webhooks: Option<Arc<dyn crate::github::CodeWebhookHandler>>,
    /// What starts OneUptime AI's Code tasks for a saving's pull request (`ou_ai`'s, as the
    /// server wires them); none answers that the server does not open one.
    pub cloud_savings_code_tasks: Option<Arc<dyn crate::cloud_savings::code_fix::SavingsCodeTasks>>,
    /// Starting value of `SERVER_PRODUCTS` environment variable.
    pub server_products_env: String,
    /// Whether `DISABLE_TELEMETRY_INGESTION` is enabled.
    pub disable_telemetry_ingestion: bool,
    /// Optional `GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE` override.
    pub env_let_projects_choose_call_voice: Option<bool>,
    /// The locks a monitor's status changes are made under, one at a time:
    /// Node's semaphore in Valkey (`Semaphore.lock`), so a change made here
    /// waits for one Node is making; in-process when no Valkey is set up.
    pub monitor_locks: Arc<dyn DistributedLock>,
    /// Where a WebAuthn prompt's challenge is kept until it is answered.
    pub challenges: Arc<dyn ChallengeStore>,
    /// Where a session's confirmation that it's its person's, and its
    /// attempts, are kept (Node keeps both in Valkey).
    pub reauthentication: Arc<dyn ReauthenticationStore>,
    /// The identity routes' attempt limits (Node's `IdentityRateLimit`).
    pub identity_rate_limit: Arc<IdentityRateLimit>,
    /// How many codes a person may try, and ask for, for their notification methods
    /// (Node's `VerificationCodeRateLimit`): per method, per person and per client address.
    pub verification_rate_limit: Arc<VerificationCodeRateLimit>,
    /// Public & team message rate limits (Node's `PublicMessageRateLimit`), including
    /// per-project and global team invitation caps (`assert_project_may_invite`).
    pub message_limits: Arc<MessageLimits>,
    /// How a request's client address is read (`TRUSTED_PROXY_HOPS`).
    pub client_ip: ClientIpResolver,
    /// Reads where a request came from, for the emails that tell an account's owner.
    pub request_origins: RequestOriginReader,
    /// Where the sign-in pages read their providers, for a page that names them. `None` on a
    /// state without a database.
    pub identities: Option<Arc<dyn IdentityStore>>,
    /// What a route does once its answer has gone, an email about it above all.
    pub after_answer: AfterAnswer,
    /// The clouds a savings change is made in, and this OneUptime's own AWS identity
    /// (the IAM role way of connecting AWS). `None` on a server that reaches none.
    pub clouds: Option<crate::cloud_savings::clouds::Clouds>,
    /// How a person's savings change tells the resource's owners what OneUptime could not
    /// do - a schedule's stop it could not start again - as the step job tells them.
    /// `None` until a deployment wires its mail.
    pub savings_mail: Option<Arc<ou_notifications::email_service::MailService>>,
    /// The server's records, with every table's hooks: what a route makes a record through when
    /// the record's own rules are to run, as a person's run of an auto import rule makes
    /// devices and monitors. `None` until a deployment wires it.
    pub records: Option<Arc<ou_db_pg::PgService>>,
    /// What builds a person's permissions again once a route here ends a membership of
    /// theirs (`TeamMemberService.refreshTokens`), as the membership's own delete hook does:
    /// filled by the app with the resolver that keeps them. Unfilled, nothing is built again.
    pub permissions: PermissionRefreshRelay,
    /// The server's own mail, for what a route emails once it has answered:
    /// Give feedback, to the team that reads it. `None` until a deployment
    /// wires its mail, and then nothing is said to be emailed.
    pub mail: Option<Arc<ou_notifications::email_service::MailService>>,
    /// Which Enterprise Edition features work now: none on the Community Edition.
    pub enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// Enterprise license seat-limit checker enforced when creating missing users via
    /// admin bulk profile import (`#16133`). Defaults to [`NoSeatLimit`].
    pub seat_limit_checker: Arc<dyn SeatLimitChecker>,
    /// What the product feedback routes count in this process: each person's
    /// answers an hour, and how much Give feedback is emailed.
    pub product_feedback_limits: Arc<crate::product_feedback::ProductFeedbackLimits>,
    /// Server-side PostHog analytics, `MarketingEvent` queue dispatch, and
    /// Google Analytics Measurement Protocol (`#14695`, `#15568`).
    pub saas_analytics: Arc<crate::saas_analytics::SaasAnalytics>,
    /// Optional override for the guarded HTTP transport used by
    /// `POST /api/device-management-connection/test` (used by tests; production defaults to
    /// `device_management::transport::Guarded`).
    pub device_management_transport:
        Option<Arc<dyn crate::device_management::transport::Transport>>,
    /// Per-replica 5-second cache and live degradation tracker for `GET /api/project-server-impact`.
    pub(crate) server_impact: crate::projects::server_impact::ServerImpactCache,
}

/// The accounts and sign-in providers of `store`'s database; none where it has none.
fn identities_of(
    store: &dyn CoreStore,
    config: &CoreDomainConfig,
) -> Option<Arc<dyn IdentityStore>> {
    let pool = store.pg_pool()?;
    let secret = config.encryption_secret.clone();
    let mut auth = AuthConfig::new(config.host.clone(), config.http_protocol, secret);
    auth.previous_encryption_secret = config.previous_encryption_secret.clone();
    Some(Arc::new(PgIdentityStore::new(pool.clone(), &auth)))
}

impl std::fmt::Debug for CoreDomainState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreDomainState")
            .field("config", &self.config)
            .field("clock", &self.clock)
            .finish()
    }
}

impl CoreDomainState {
    /// Builds a `CoreDomainState` wired with all in-memory test providers.
    /// Production servers use [`Self::with_refusing_providers`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_in_memory_providers(
        config: CoreDomainConfig,
        auth: Arc<dyn AuthResolver>,
        store: Arc<dyn CoreStore>,
    ) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let local_cache = Arc::new(LocalCacheBackend::new(MONITOR_LOCKS_KEPT));
        let identities = identities_of(store.as_ref(), &config);
        let default_plans = SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,price_free_m,price_free_y,0,0,1,0",
            ),
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,price_growth_m,price_growth_y,22,220,2,14",
            ),
            (
                "SUBSCRIPTION_PLAN_SCALE",
                "Scale,price_scale_m,price_scale_y,99,990,3,14",
            ),
            (
                "SUBSCRIPTION_PLAN_ENTERPRISE",
                "Enterprise,price_ent_m,price_ent_y,-1,-1,4,14",
            ),
        ]);
        Self {
            config,
            auth,
            store,
            challenges: Arc::new(InMemoryChallengeStore::new()),
            reauthentication: Arc::new(InMemoryReauthenticationStore::new(Arc::clone(&clock))),
            identity_rate_limit: Arc::new(IdentityRateLimit::new(
                Arc::new(InMemoryRateLimitStore::with_clock(Arc::clone(&clock))),
                IdentityRateLimitConfig::default(),
            )),
            verification_rate_limit: Arc::new(VerificationCodeRateLimit::new(
                Arc::new(InMemoryRateLimitStore::with_clock(Arc::clone(&clock))),
                VerificationCodeRateLimitConfig::default(),
            )),
            message_limits: Arc::new(MessageLimits::new(
                Arc::new(InMemoryRateLimitStore::with_clock(Arc::clone(&clock))),
                MessageLimitConfig::default(),
                ClientIpResolver::default(),
            )),
            client_ip: ClientIpResolver::default(),
            request_origins: RequestOriginReader::default(),
            identities,
            after_answer: AfterAnswer::default(),
            clouds: None,
            savings_mail: None,
            records: None,
            permissions: PermissionRefreshRelay::new(),
            mail: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            seat_limit_checker: Arc::new(NoSeatLimit),
            product_feedback_limits: Arc::default(),
            saas_analytics: Arc::default(),
            device_management_transport: None,
            server_impact: crate::projects::server_impact::ServerImpactCache::default(),
            clock,
            domain_verifier: Arc::new(InMemoryDomainVerifier::default()),
            custom_domains: None,
            dns: None,
            ai_converter: Arc::new(InMemoryAiQueryConverter),
            probe_notifier: Arc::new(InMemoryProbeNotifier),
            github_client: Arc::new(InMemoryGitHubClient),
            account_mailer: Arc::new(InMemoryAccountMailer::new()),
            server_alert_tests: Arc::new(
                ou_workers::executors::server_alert_test::NotServedServerAlertTests,
            ),
            controller_prober: Arc::new(InMemoryControllerProber),
            cloud_client: Arc::new(InMemoryCloudConnectionClient),
            billing_provider: None,
            balance_recharges: BalanceRechargesRelay::default(),
            project_billing_hooks: None,
            subscription_plans: default_plans,
            cache: Some(Arc::clone(&local_cache) as Arc<dyn CacheBackend>),
            atomic_cache: Some(Arc::clone(&local_cache) as Arc<dyn AtomicCacheBackend>),
            clickhouse: None,
            github_app: GitHubAppConfig {
                app_id: Some("10001".to_string()),
                app_name: Some("OneUptime".to_string()),
                client_id: Some("test-github-client-id".to_string()),
                client_secret: Some("test-github-client-secret".to_string()),
                private_key: None,
            },
            code_webhooks: None,
            cloud_savings_code_tasks: None,
            server_products_env: String::new(),
            disable_telemetry_ingestion: false,
            env_let_projects_choose_call_voice: None,
            monitor_locks: local_cache,
        }
    }

    /// The state a OneUptime server mounts the core domain's routes on: its
    /// records in `store` (for a server, [`crate::PgCoreStore`] over Node's
    /// tables), and in `cache` (for a server, Valkey, where Node keeps them
    /// too, under the same keys) its WebAuthn prompts' challenges, its
    /// sessions' confirmations and attempts, its identity routes' attempt
    /// counts and its monitors' status locks - so a prompt started on one
    /// replica, or before a restart, is answered on another. The attempt
    /// limits and the proxy hops a client's address is read through are the
    /// ones `env` sets (`IDENTITY_LOGIN_RATE_LIMIT` and its kin,
    /// `TRUSTED_PROXY_HOPS`). Wires live domain, monitor-refresh, GitHub,
    /// controller, and cloud providers where their dependencies are configured,
    /// and refuses unconfigured optional providers until the host wires them
    /// (for example `ai_converter` and `account_mailer`).
    pub fn with_refusing_providers<C>(
        config: CoreDomainConfig,
        auth: Arc<dyn AuthResolver>,
        store: Arc<dyn CoreStore>,
        cache: Arc<C>,
        env: &EnvSource,
    ) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
    {
        #[cfg(any(test, feature = "testkit"))]
        let not_served = Arc::new(NotServed);
        #[cfg(not(any(test, feature = "testkit")))]
        let not_served = Arc::new(UnconfiguredProviders);
        let plan_vars: Vec<(&str, String)> = [
            "SUBSCRIPTION_PLAN_FREE",
            "SUBSCRIPTION_PLAN_BASIC",
            "SUBSCRIPTION_PLAN_GROWTH",
            "SUBSCRIPTION_PLAN_SCALE",
            "SUBSCRIPTION_PLAN_ENTERPRISE",
        ]
        .into_iter()
        .filter_map(|k| env.get_non_empty(k).map(|v| (k, v)))
        .collect();
        let subscription_plans = SubscriptionPlans::from_env(plan_vars);
        let server_products_env = env.get_non_empty("SERVER_PRODUCTS").unwrap_or_default();
        let disable_telemetry_ingestion = env
            .get_non_empty("DISABLE_TELEMETRY_INGESTION")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        let env_let_projects_choose_call_voice = env
            .get_non_empty("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE")
            .and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            });
        let github_app = GitHubAppConfig::from_env(env);
        let github_client: Arc<dyn GitHubClient> =
            if github_app.client_id.is_some() && github_app.client_secret.is_some() {
                Arc::new(LiveGitHubClient::new(github_app.clone()))
            } else {
                not_served.clone()
            };
        let probe_notifier: Arc<dyn ProbeNotifier> = Arc::new(
            crate::monitors_parity::StoreMonitorRefresher::new(Arc::clone(&store)),
        );
        let clickhouse = crate::network_parity::clickhouse_client_from_env(env).map(Arc::new);
        let identities = identities_of(store.as_ref(), &config);
        let clouds = match crate::cloud_savings::clouds::Clouds::new(Arc::new(env.clone())) {
            Ok(clouds) => Some(clouds.with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>)),
            Err(error) => {
                tracing::error!(
                    "Cloud savings: no client for the clouds could be built, so no change is made in one and the IAM role way of connecting AWS is not offered: {error}"
                );
                None
            }
        };
        let (controller_prober, cloud_client): (
            Arc<dyn ControllerProber>,
            Arc<dyn CloudConnectionClient>,
        ) = if let Some(pool) = store.pg_pool() {
            let mut live_cloud = LiveCloudConnectionClient::new(pool.clone())
                .with_encryption_secrets(
                    config.encryption_secret.clone(),
                    config.previous_encryption_secret.clone(),
                );
            if let Some(clouds_ref) = clouds.clone() {
                live_cloud = live_cloud.with_clouds(clouds_ref);
            }
            (
                Arc::new(
                    LiveControllerProber::new(pool.clone()).with_encryption_secrets(
                        config.encryption_secret.clone(),
                        config.previous_encryption_secret.clone(),
                    ),
                ),
                Arc::new(live_cloud),
            )
        } else {
            (not_served.clone(), not_served.clone())
        };
        Self {
            config,
            auth,
            store,
            clock: Arc::new(SystemClock),
            domain_verifier: Arc::new(LiveDomainVerifier::new()),
            custom_domains: None,
            dns: Some(Arc::new(LiveDnsResolver::from_system_resolv_conf())),
            ai_converter: not_served,
            probe_notifier,
            github_client,
            account_mailer: Arc::new(UndeliveredAccountMailer),
            server_alert_tests: Arc::new(
                ou_workers::executors::server_alert_test::NotServedServerAlertTests,
            ),
            controller_prober,
            cloud_client,
            billing_provider: None,
            balance_recharges: BalanceRechargesRelay::default(),
            project_billing_hooks: None,
            subscription_plans,
            cache: Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
            atomic_cache: Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            clickhouse,
            github_app,
            code_webhooks: None,
            cloud_savings_code_tasks: None,
            server_products_env,
            disable_telemetry_ingestion,
            env_let_projects_choose_call_voice,
            challenges: Arc::new(CacheChallengeStore::new(Arc::clone(&cache))),
            reauthentication: Arc::new(CacheReauthenticationStore::new(Arc::clone(&cache))),
            identity_rate_limit: Arc::new(IdentityRateLimit::new(
                Arc::new(CacheRateLimitStore::new(Arc::clone(&cache))),
                IdentityRateLimitConfig::from_env(env),
            )),
            verification_rate_limit: Arc::new(VerificationCodeRateLimit::new(
                Arc::new(CacheRateLimitStore::new(Arc::clone(&cache))),
                VerificationCodeRateLimitConfig::from_env(env),
            )),
            message_limits: Arc::new(MessageLimits::new(
                Arc::new(CacheRateLimitStore::new(Arc::clone(&cache))),
                MessageLimitConfig::from_env(env),
                ClientIpResolver::from_env(env),
            )),
            client_ip: ClientIpResolver::from_env(env),
            request_origins: RequestOriginReader::from_env(env),
            identities,
            after_answer: AfterAnswer::default(),
            monitor_locks: cache,
            clouds,
            savings_mail: None,
            records: None,
            permissions: PermissionRefreshRelay::new(),
            mail: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            seat_limit_checker: Arc::new(NoSeatLimit),
            product_feedback_limits: Arc::default(),
            saas_analytics: Arc::new(crate::saas_analytics::SaasAnalytics::from_env(env, false)),
            device_management_transport: None,
            server_impact: crate::projects::server_impact::ServerImpactCache::default(),
        }
    }

    /// This state, keeping what it caches in `cache` - for a server, the
    /// cache every replica shares - and, when that is Valkey, reading the
    /// probes' status from the hashes the probe ingest writes there (`#14074`).
    #[must_use]
    pub fn with_atomic_cache<C>(mut self, cache: Arc<C>) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + 'static,
    {
        if let Some(clouds) = self.clouds.take() {
            self.clouds = Some(clouds.with_cache(Arc::clone(&cache) as Arc<dyn CacheBackend>));
        }
        self.cache = Some(Arc::clone(&cache) as Arc<dyn CacheBackend>);
        self.atomic_cache = Some(cache as Arc<dyn AtomicCacheBackend>);
        self
    }

    /// What this state was built with, for the server's start-up report:
    /// whether the probes' status is read from Valkey, where the probe ingest
    /// writes it.
    pub fn wiring(&self) -> Vec<(&'static str, bool)> {
        let in_valkey = self
            .cache
            .as_ref()
            .is_some_and(|cache| cache.as_valkey().is_some());
        vec![("probe_status_in_valkey", in_valkey)]
    }

    /// Attaches a `ClickHouseClient` for host log session & Meraki traffic queries (`#14156`, `#14157`).
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: Arc<ClickHouseClient>) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Attaches an Enterprise seat-limit checker (`#16133`).
    #[must_use]
    pub fn with_seat_limit_checker(mut self, checker: Arc<dyn SeatLimitChecker>) -> Self {
        self.seat_limit_checker = checker;
        self
    }

    /// Builds the `ou_billing::BillingService` facade from this state's settings and provider.
    pub fn billing_service(&self) -> BillingService {
        BillingService::new(
            BillingSettings {
                enabled: self.config.billing_enabled,
                test_environment: false,
                watched_table_price_id: String::new(),
            },
            self.billing_provider.clone(),
        )
    }

    /// Reads time off `clock` from now on, with the in-memory stores that
    /// keep things for a while (confirmations, attempt counts) reading it too (for tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.reauthentication = Arc::new(InMemoryReauthenticationStore::new(Arc::clone(&clock)));
        self.identity_rate_limit = Arc::new(IdentityRateLimit::new(
            Arc::new(InMemoryRateLimitStore::with_clock(Arc::clone(&clock))),
            IdentityRateLimitConfig::default(),
        ));
        self.verification_rate_limit = Arc::new(VerificationCodeRateLimit::new(
            Arc::new(InMemoryRateLimitStore::with_clock(Arc::clone(&clock))),
            VerificationCodeRateLimitConfig::default(),
        ));
        self.clock = clock;
    }

    /// Current epoch timestamp in milliseconds as `i64`.
    pub fn now_ms(&self) -> i64 {
        i64::try_from(self.clock.now_ms()).unwrap_or(i64::MAX)
    }

    /// Helper returning an empty JSON map for optional request payloads.
    pub fn empty_object() -> Map<String, Value> {
        Map::new()
    }
}

#[cfg(not(any(test, feature = "testkit")))]
#[derive(Debug, Clone, Copy, Default)]
struct UnconfiguredProviders;

#[cfg(not(any(test, feature = "testkit")))]
#[async_trait]
impl AiQueryConverter for UnconfiguredProviders {
    async fn convert_query(
        &self,
        _project_id: &str,
        _user_id: Option<&str>,
        _body: &Value,
        _is_for_monitor: bool,
    ) -> Result<Value, DomainError> {
        Err(DomainError::BadData(
            "OneUptime AI query conversion is not configured on this server.".to_string(),
        ))
    }
}

#[cfg(not(any(test, feature = "testkit")))]
#[async_trait]
impl ControllerProber for UnconfiguredProviders {
    async fn test_connection(
        &self,
        _ctx: &ConnectionTestContext,
        _payload: &Value,
    ) -> Result<Value, DomainError> {
        Err(DomainError::BadData(
            "Network controller probing requires a configured PostgreSQL store.".to_string(),
        ))
    }

    async fn read_now(
        &self,
        _project_id: &str,
        _connection_id: &str,
    ) -> Result<Value, DomainError> {
        Err(DomainError::BadData(
            "Reading a network controller requires a configured PostgreSQL store.".to_string(),
        ))
    }
}

#[cfg(not(any(test, feature = "testkit")))]
#[async_trait]
impl CloudConnectionClient for UnconfiguredProviders {
    async fn test_connection(
        &self,
        _ctx: &ConnectionTestContext,
        _payload: &Value,
    ) -> Result<Value, DomainError> {
        Err(DomainError::BadData(
            "Cloud connection testing requires a configured PostgreSQL store.".to_string(),
        ))
    }

    async fn read_now(
        &self,
        _project_id: &str,
        _connection_id: &str,
    ) -> Result<Value, DomainError> {
        Err(DomainError::BadData(
            "Reading a cloud connection requires a configured PostgreSQL store.".to_string(),
        ))
    }

    async fn run_ai_access_test(
        &self,
        _project_id: &str,
        _resource_type: &str,
        _resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        Err(DomainError::BadData(
            "Testing resource AI access requires a configured PostgreSQL store.".to_string(),
        ))
    }
}

#[cfg(not(any(test, feature = "testkit")))]
#[async_trait]
impl GitHubClient for UnconfiguredProviders {
    async fn list_installation_choices(&self, _user_id: &str) -> Result<Vec<Value>, DomainError> {
        Err(DomainError::BadData(
            "GitHub App integration is not configured on this server.".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_totp_and_record_redact_secrets_in_debug() {
        let totp = UserTotpAuthenticator {
            id: "totp-1".to_string(),
            name: "Authenticator".to_string(),
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            is_verified: true,
        };
        let totp_dbg = format!("{totp:?}");
        assert!(totp_dbg.contains("[REDACTED]"));
        assert!(!totp_dbg.contains("JBSWY3DPEHPK3PXP"));

        let mut user = UserRecord::new("u1", "alice@example.com", "Alice");
        user.password_hash = Some("argon2-hash-secret".to_string());
        user.password_salt = Some("salt-secret-value".to_string());
        user.backup_code_hashes = vec!["backup-hash-1".to_string()];
        user.pending_webauthn_challenge = Some("challenge-secret-xyz".to_string());
        user.reset_password_token_hash = Some("reset-token-secret".to_string());
        user.totp_authenticators = vec![totp];

        let user_dbg = format!("{user:?}");
        assert!(user_dbg.contains("[REDACTED]"));
        assert!(!user_dbg.contains("argon2-hash-secret"));
        assert!(!user_dbg.contains("salt-secret-value"));
        assert!(!user_dbg.contains("backup-hash-1"));
        assert!(!user_dbg.contains("challenge-secret-xyz"));
        assert!(!user_dbg.contains("reset-token-secret"));
        assert!(!user_dbg.contains("JBSWY3DPEHPK3PXP"));

        let ctx = ConnectionTestContext {
            project_id: Some("11111111-1111-4111-8111-111111111111".to_string()),
            encryption_secret: Some("primary-secret-value".to_string()),
            previous_encryption_secret: Some("previous-secret-value".to_string()),
        };
        let ctx_dbg = format!("{ctx:?}");
        assert!(ctx_dbg.contains("[REDACTED]"));
        assert!(!ctx_dbg.contains("primary-secret-value"));
        assert!(!ctx_dbg.contains("previous-secret-value"));

        // GitHubAppConfig Debug redaction & from_env + CoreDomainState::from_env branches
        let mut env = EnvSource::new();
        env.set("GITHUB_APP_ID", "12345");
        env.set("GITHUB_APP_NAME", "ou-app");
        env.set("GITHUB_APP_CLIENT_ID", "cid-1");
        env.set("GITHUB_APP_CLIENT_SECRET", "gh-super-secret");
        env.set("GITHUB_APP_PRIVATE_KEY", "pem-private-secret");
        env.set("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", "true");
        let gh = GitHubAppConfig::from_env(&env);
        let gh_dbg = format!("{gh:?}");
        assert!(gh_dbg.contains("<redacted>"));
        assert!(!gh_dbg.contains("gh-super-secret"));
        assert!(!gh_dbg.contains("pem-private-secret"));

        let auth = Arc::new(ou_base_api::InMemoryAuthResolver::new("st-sec"));
        let store: Arc<dyn CoreStore> = Arc::new(InMemoryCoreStore::new());
        let cache = Arc::new(ou_cache::LocalCacheBackend::new(16));
        let st_true = CoreDomainState::with_refusing_providers(
            CoreDomainConfig::default(),
            Arc::clone(&auth) as Arc<dyn AuthResolver>,
            Arc::clone(&store),
            Arc::clone(&cache),
            &env,
        );
        assert_eq!(st_true.env_let_projects_choose_call_voice, Some(true));

        env.set("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", "false");
        let st_false = CoreDomainState::with_refusing_providers(
            CoreDomainConfig::default(),
            Arc::clone(&auth) as Arc<dyn AuthResolver>,
            Arc::clone(&store),
            Arc::clone(&cache),
            &env,
        );
        assert_eq!(st_false.env_let_projects_choose_call_voice, Some(false));

        env.set("GLOBAL_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE", "maybe");
        let st_none = CoreDomainState::with_refusing_providers(
            CoreDomainConfig::default(),
            auth,
            store,
            cache,
            &env,
        );
        assert_eq!(st_none.env_let_projects_choose_call_voice, None);
    }
}
