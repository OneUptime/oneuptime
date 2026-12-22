//! What the real executors share: the stores a job reads and writes through
//! ([`ExecutorDeps`]), and the few things every domain file does alike.
//!
//! A job reads PostgreSQL as Node's job reads it, with the SQL its service's
//! reads come to, and writes a record through [`PgService`], as Node writes
//! it through the record's service: the hooks registered on the service for
//! the record's table run around the write, as Node's service hooks do. A
//! write Node makes straight to the table (`getRepository().update`, a query
//! of its own) is made straight to the table here too.

use crate::cron::HandlerError;
use async_trait::async_trait;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::health_history::HealthCheck;
use ou_cache::{AtomicCacheBackend, CacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_crypto::read_stored_value;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::workspace_messaging::{NotPortedWorkspaceMessaging, WorkspaceMessaging};
use ou_db_pg::{InteractionProps, PgService};
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_schema_ir::PgTableDescriptor;
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Hook called by `RecordCreatedFollowUp` to evaluate on-call rules and start
/// real `OnCallDutyPolicyExecutionLog` runs for a newly created `Incident`,
/// `Alert`, `IncidentEpisode`, or `AlertEpisode` (#14413).
///
/// Kept as a trait in `ou-workers` so `ou-app` can wire `ou-domain-incidents`'s
/// `schedule_on_call_policies_for_record` without creating a circular crate edge.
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

    /// Whether `project_id` may take telemetry now, as every ingest path admits it: a project a
    /// master admin blocked may not, nor one pay-as-you-go billing refuses
    /// (`ProjectService.isProjectBlocked`, `PayAsYouGoBillingService.requirePayAsYouGo`).
    async fn admit(&self, project_id: Uuid) -> Result<bool, String>;
}

/// The stores and clients the real executors read and write through.
///
/// `service` is the server's own [`PgService`], with every record's hooks
/// registered on it, so a record a job writes is written as any other write
/// of it is. `cache` is the shared cache (Valkey), and `pubsub` its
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
    /// The shared cache.
    pub cache: Arc<dyn CacheBackend>,
    /// The shared cache's publisher, where generations are announced.
    pub pubsub: Option<Arc<dyn PubSubBackend>>,
    /// The telemetry store, ClickHouse. The server always sets it.
    pub clickhouse: Option<ClickHouseClient>,
    /// The shared Valkey itself, for what Node's jobs do with its client
    /// directly (locks, sorted sets, scripts). The server always sets it.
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
    /// engine, which the server sets; [`NotPortedWorkspaceMessaging`], which posts nothing and
    /// says so, where none is set.
    pub workspace_messaging: Arc<dyn WorkspaceMessaging>,
    /// What keeps the on-call user groups (Slack user groups, Microsoft Teams
    /// tags) in step: the server's, which keeps what it reads between runs;
    /// one made from these stores for each run where none is set.
    pub workspace_user_groups: Option<Arc<WorkspaceUserGroupSync>>,
    /// What posts messages as projects' bots, such as workspace summaries: the server's, which
    /// keeps the tokens it reads between runs; one made from these stores for each run where
    /// none is set.
    pub workspace_bot_posts: Option<WorkspaceBotPosts>,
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
            .field("branding", &self.branding)
            .field("trial_gate", &self.trial_gate)
            .field("billing_enabled", &self.billing_enabled)
            .field("is_enterprise_edition", &self.is_enterprise_edition)
            .field("enterprise_features", &self.enterprise_features)
            .field("has_claims", &self.claims.is_some())
            .field("telemetry_importer", &self.telemetry_importer)
            .finish_non_exhaustive()
    }
}

impl ExecutorDeps {
    /// The executors' stores: `pool`, `service` and the shared `cache`, with
    /// no publisher, ClickHouse or Valkey client, OneUptime's own branding,
    /// an empty environment, billing off and no workspace engine.
    pub fn new(pool: PgPool, service: Arc<PgService>, cache: Arc<dyn CacheBackend>) -> Self {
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
            workspace_messaging: Arc::new(NotPortedWorkspaceMessaging),
            workspace_user_groups: None,
            workspace_bot_posts: None,
            claims: None,
            trial_gate: Arc::new(NothingHeldBack),
            telemetry_importer: None,
        }
    }

    /// The same stores, handing telemetry the jobs read themselves to `importer`.
    #[must_use]
    pub fn with_telemetry_importer(mut self, importer: Arc<dyn TelemetryImporter>) -> Self {
        self.telemetry_importer = Some(importer);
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

    /// The same stores, claiming what only one server may do in `claims`.
    #[must_use]
    pub fn with_claims(mut self, claims: Arc<dyn AtomicCacheBackend>) -> Self {
        self.claims = Some(claims);
        self
    }

    /// Returns the attached [`MailService`] or constructs one on demand from
    /// `self.service`, `self.cache`, `self.env`, and `self.billing_enabled`.
    pub fn effective_mail_service(&self) -> Arc<MailService> {
        if let Some(mail) = &self.mail_service {
            return Arc::clone(mail);
        }
        let mut warnings = Vec::new();
        let block_private = self.env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            self.billing_enabled,
            false,
            &mut warnings,
        );
        let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
            .iter()
            .filter_map(|&name| Some((name.to_string(), self.env.get(name)?.to_string())))
            .collect();
        let server_env = read_server_email_environment(&values);
        let store = Arc::new(
            PgEmailStore::new(Arc::clone(&self.service))
                .with_enterprise_features(Arc::clone(&self.enterprise_features)),
        );
        let transports = Arc::new(ProviderMailTransports::new(
            Arc::clone(&self.cache),
            EgressPolicy::new(block_private),
        ));
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled: self.billing_enabled,
            server_support_email: None,
            year: None,
        };
        let protocol = self
            .env
            .get_non_empty("HTTP_PROTOCOL")
            .unwrap_or_else(|| "http".to_string());
        let host = self
            .env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        let admin_dashboard_url = format!("{protocol}://{host}/admin");
        Arc::new(MailService::new(
            store,
            transports,
            server_env,
            render_settings,
            admin_dashboard_url,
        ))
    }

    /// Base URL of this OneUptime installation (`{HTTP_PROTOCOL}://{HOST}`),
    /// trimming any trailing slash.
    pub fn public_base_url(&self) -> String {
        let protocol = self
            .env
            .get_non_empty("HTTP_PROTOCOL")
            .unwrap_or_else(|| "http".to_string());
        let host = self
            .env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        format!("{protocol}://{}", host.trim_end_matches('/'))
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

/// A run that failed with `err`, as the job's own error.
pub fn failed(err: impl fmt::Display) -> HandlerError {
    HandlerError::Failed(describe(err))
}

/// What went wrong, in the error's own words (Node's `error.message`).
pub fn describe(err: impl fmt::Display) -> String {
    err.to_string()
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(failed("no"), HandlerError::Failed("no".to_string()));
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
            .with_workspace_messaging(Arc::new(NotPortedWorkspaceMessaging))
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
        Ok(())
    }
}
