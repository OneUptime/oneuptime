//! What the hooks of every crate may use beside the service each write runs through
//! ([`ModelHookDeps`]): built once by the app (`ou-app`'s `AppDatabase`), as Node reads its
//! settings once, and handed to every crate's `register_model_hooks`, whose hooks keep the
//! parts they use.

use std::fmt;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock, PubSubBackend};
use ou_config::{EnvSource, FreePlanLimits, SourceMapLimits};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::workspace_messaging::WorkspaceMessagingRelay;
use ou_db_pg::{AccessChangeRelay, DbError, PermissionRefreshRelay};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::js;
use crate::record_entries::RecordFeeds;
use crate::subscriber_messages::StatusPageSubscriberMessagesRelay;
use crate::webhook_addresses::WebhookAddresses;
use ou_db_pg::private_user_invitations::PrivateUserInvitationsRelay;

/// The cache a hook keeps what it shares with the other servers in: the app's Valkey
/// (`ValkeyCacheBackend`), or in a test ou-cache's in-process `LocalCacheBackend`. Its keys,
/// its locks, its channels and its one-step changes to a key are each trait's.
pub trait HookCache: CacheBackend + AtomicCacheBackend + DistributedLock + PubSubBackend {}

impl<T> HookCache for T where
    T: CacheBackend + AtomicCacheBackend + DistributedLock + PubSubBackend + ?Sized
{
}

/// Enterprise license seat-limit check invoked before creating a new `User`
/// (`EnterpriseEdition.assertSeatAvailableForNewUser`, `#16133`).
#[async_trait]
pub trait UserSeatLimitChecker: Send + Sync + fmt::Debug {
    /// Refuses creating another user with `DbError::BadData` when the installation's
    /// Enterprise license has no seat left. No-op on Community Edition and Cloud.
    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError>;
}

/// Whether this server can send email to anybody (Node's
/// `ServerSendingStatus.canSendEmailPublicly`): asked before somebody asks for a change that only
/// an email can confirm.
#[async_trait]
pub trait ServerEmailStatus: Send + Sync + fmt::Debug {
    /// Whether an email to any address goes out. A status that cannot be read is a no.
    async fn can_send_email(&self) -> bool;
}

/// What the lookup of a domain's TXT record found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainTxtRecord {
    /// The record is there.
    Found,
    /// It is not: the domain has other TXT records, or none.
    Missing,
    /// The domain's TXT records could not be read, for what these words say: no DNS server
    /// answered, or the domain does not exist.
    Unread(String),
}

/// Looks up the TXT record that verifies a project's domain (Node's `Domain.verifyTxtRecord`).
#[async_trait]
pub trait DomainTxtRecords: Send + Sync + fmt::Debug {
    /// Whether `domain` has a TXT record that says `text`.
    async fn look_up(&self, domain: &str, text: &str) -> DomainTxtRecord;
}

/// What one saved graph of a workflow changed from the one before it, as its version history says
/// it: a line for each change, and how many changes there were before the lines were cut. Asked
/// with `true`, it says which cards were moved too (`WorkflowVersionService.describeChanges`).
pub type WorkflowChanges =
    fn(before: &Value, after: &Value, with_moves: bool) -> (Vec<String>, usize);

/// Canonical on-call schedule roster refresher invoked by schedule layer & layer-user hooks
/// (`A5-T2-06`) and `leave_project` (`A5-T2-07`), delegating to `ScheduleChangeTeller::tell`
/// in `ou-domain-incidents` so hand-off notifications, time logs, holiday calendars, and
/// policy-scoped overrides all run through the single canonical path.
#[async_trait]
pub trait ScheduleRosterRefresher: Send + Sync + fmt::Debug {
    /// Re-resolves `schedule_id`'s roster in `project_id`, sends hand-off notifications,
    /// bumps `shiftConfigVersion`, and propagates shift reminders for `extra_user_ids`.
    async fn refresh_schedule(&self, project_id: Uuid, schedule_id: Uuid, extra_user_ids: &[Uuid]);
}

/// Late-bound relay to [`ScheduleRosterRefresher`], filled by `ou-app` once
/// `ScheduleChangeTeller` is constructed.
#[derive(Clone, Default)]
pub struct ScheduleRosterRefresherRelay(Arc<OnceLock<Arc<dyn ScheduleRosterRefresher>>>);

impl fmt::Debug for ScheduleRosterRefresherRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScheduleRosterRefresherRelay")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl ScheduleRosterRefresherRelay {
    /// Creates an empty relay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay; returns `false` if it was already filled.
    pub fn fill(&self, refresher: Arc<dyn ScheduleRosterRefresher>) -> bool {
        self.0.set(refresher).is_ok()
    }

    /// Returns the filled refresher, if any.
    pub fn get(&self) -> Option<&Arc<dyn ScheduleRosterRefresher>> {
        self.0.get()
    }
}

/// Clears cached on-call readiness answers when server-wide notification settings change
/// (`GlobalConfig.allowUnverifiedAdminPhoneNotifications` or `disablePushNotifications`,
/// #13518 / #21210).
pub trait ReadinessCacheInvalidator: Send + Sync + fmt::Debug {
    /// Drops cached readiness entries for `project_id`, or across every project when `None`.
    fn clear_readiness_cache(&self, project_id: Option<&str>);
}

/// Late-bound relay to [`ReadinessCacheInvalidator`], filled by `ou-app` once
/// `IncidentsDomainState` is constructed.
#[derive(Clone, Default)]
pub struct ReadinessCacheInvalidatorRelay(Arc<OnceLock<Arc<dyn ReadinessCacheInvalidator>>>);

impl fmt::Debug for ReadinessCacheInvalidatorRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadinessCacheInvalidatorRelay")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl ReadinessCacheInvalidatorRelay {
    /// Creates an empty relay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay; returns `false` if it was already filled.
    pub fn fill(&self, invalidator: Arc<dyn ReadinessCacheInvalidator>) -> bool {
        self.0.set(invalidator).is_ok()
    }

    /// Clears cached readiness entries if the relay has been filled.
    pub fn clear(&self, project_id: Option<&str>) {
        if let Some(invalidator) = self.0.get() {
            invalidator.clear_readiness_cache(project_id);
        }
    }
}

/// Callback invoked when an `AlertOnCallRule` or `IncidentOnCallRule` stops holding pages for
/// OneUptime AI (disabled, `whenToPage` changed away from `After OneUptime AI`, or deleted)
/// (`AiFirstResponderRules.handOffForRules`, `A5-T2-05`).
#[async_trait]
pub trait AiFirstResponderHandoff: Send + Sync + fmt::Debug {
    /// Hands off all active AI first-responder holds (`status = 'Waiting' AND aiHoldOutcome = 'Holding'`)
    /// for `policy_ids` in `project_id` with `reason`.
    async fn hand_off_for_policies(&self, project_id: Uuid, policy_ids: &[Uuid], reason: &str);
}

/// Late-bound relay to [`AiFirstResponderHandoff`], filled by `ou-app` if live immediate
/// escalation execution is wired; when unfilled, `OnCallRuleHooks` transitions held
/// `OnCallDutyPolicyExecutionLog` rows directly in PostgreSQL.
#[derive(Clone, Default)]
pub struct AiFirstResponderHandoffRelay(Arc<OnceLock<Arc<dyn AiFirstResponderHandoff>>>);

impl fmt::Debug for AiFirstResponderHandoffRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiFirstResponderHandoffRelay")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl AiFirstResponderHandoffRelay {
    /// Creates an empty relay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fills the relay; returns `false` if it was already filled.
    pub fn fill(&self, handoff: Arc<dyn AiFirstResponderHandoff>) -> bool {
        self.0.set(handoff).is_ok()
    }

    /// Returns the filled handoff handler, if any.
    pub fn get(&self) -> Option<&Arc<dyn AiFirstResponderHandoff>> {
        self.0.get()
    }
}

/// What the hooks need beside the service each write runs through. A server without some
/// part (a test's) leaves it at its default: billing off, no pool, no cache, the dashboard
/// on `http://localhost`, and a relay no one has filled.
#[derive(Clone, Default)]
#[non_exhaustive]
pub struct ModelHookDeps {
    /// Whether the server bills its projects (`BILLING_ENABLED`): only then do a plan's
    /// limits hold.
    pub billing_enabled: bool,
    /// The app's PostgreSQL pool, for the statements a hook runs itself.
    pub postgres: Option<PgPool>,
    /// The app's Valkey, where there is one.
    pub cache: Option<Arc<dyn HookCache>>,
    /// Where the dashboard is, for the links a hook writes.
    pub dashboard_url: DashboardUrl,
    /// Where a hook announces the changes to who may do what it makes (Node's
    /// `RealtimeAccessChanges.announce`): the app fills it with its session checks' resolver.
    pub access_changes: AccessChangeRelay,
    /// Where a hook refreshes or invalidates cached user/project permission snapshots
    /// (`AccessTokenService.refreshUserAllPermissions` / `TeamMemberService.refreshTokens`).
    pub permissions: PermissionRefreshRelay,
    /// What a source map written through the API may be (`SOURCE_MAP_*`).
    pub source_map_limits: SourceMapLimits,
    /// What a project on the Free plan may have (`ALLOWED_*_IN_FREE_PLAN`).
    pub free_plan: FreePlanLimits,
    /// The release this server runs (`APP_VERSION`, else the build's), for
    /// what a hook writes to the change log; the build's when unset.
    pub app_version: Option<String>,
    /// The domain that the addresses of Incoming Email monitors are on (`INBOUND_EMAIL_DOMAIN`).
    pub inbound_email_domain: Option<String>,
    /// What a hook posts to Slack, Microsoft Teams and the other workspaces through, and
    /// invites people to a record's channels with (Node's `WorkspaceNotificationRuleService`):
    /// the app fills it with the workspace engine once it has built the service the engine
    /// reads; until then it posts nothing, and says so.
    pub workspace_messaging: WorkspaceMessagingRelay,
    /// What switches products off on the server beside what an admin saved (`SERVER_PRODUCTS`,
    /// `DISABLE_TELEMETRY_INGESTION`): a write a hook refuses while its product is off asks it.
    pub server_products: ServerProductsSource,
    /// What counts and sends the invitation a new private user of a status page, a dashboard
    /// or a form is emailed: the app fills it once it has its mail service.
    pub private_user_invitations: PrivateUserInvitationsRelay,
    /// What sends a status page subscriber created through the API its confirmation or its
    /// welcome (`onCreateSuccess`): the app fills it once it has the status page domain.
    pub status_page_subscriber_messages: StatusPageSubscriberMessagesRelay,
    /// Where the webhooks that a project's team writes may be: on the public internet only,
    /// unless the app says what the server's administrator allows.
    pub webhook_addresses: WebhookAddresses,
    /// Enterprise license seat-limit check invoked before creating any new `User` row
    /// (`AccountWriteHooks::on_before_create`, `#16133`). `None` on Community Edition and Cloud.
    pub seat_limit_checker: Option<Arc<dyn UserSeatLimitChecker>>,
    /// Whether the server can send email, asked before a person's own change of address
    /// (`AccountWriteHooks::on_before_update`). `None` where nobody has to ask: on Cloud, which
    /// always can.
    pub server_email: Option<Arc<dyn ServerEmailStatus>>,
    /// What looks up the TXT record of a domain that an update marks as verified. Without it no
    /// update can: only Verify does then.
    pub domain_txt_records: Option<Arc<dyn DomainTxtRecords>>,
    /// Which Enterprise features work now (`EnterpriseEdition.isFeatureActive`): a project's
    /// SCIM Push Groups locks its teams only while SCIM does ([`crate::scim_team_locks`]).
    pub enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    /// Late-bound relay to the canonical on-call schedule roster refresher (`A5-T2-06`).
    pub schedule_roster_refresher: ScheduleRosterRefresherRelay,
    /// Late-bound relay clearing cached on-call readiness answers when server-wide notification
    /// settings change (#13518, #21210).
    pub readiness_cache: ReadinessCacheInvalidatorRelay,
    /// Late-bound relay to hand off AI first-responder holds when an on-call rule stops
    /// holding pages (`A5-T2-05`).
    pub ai_first_responder_handoff: AiFirstResponderHandoffRelay,
    /// Late-bound relay announcing on-call run feed transitions (`StartedFromWaiting`).
    pub on_call_run_feed: OnCallRunFeedRelay,
    /// What says what a version of a workflow changed, which reads the Workflow Builder's
    /// components. A version is kept without a line on it where there is none.
    pub workflow_changes: Option<WorkflowChanges>,
}

impl fmt::Debug for ModelHookDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelHookDeps")
            .field("billing_enabled", &self.billing_enabled)
            .field("postgres", &self.postgres.is_some())
            .field("cache", &self.cache.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .field("access_changes", &self.access_changes)
            .field("workspace_messaging", &self.workspace_messaging.is_filled())
            .finish()
    }
}

impl ModelHookDeps {
    /// The defaults: billing off, no pool, no cache, the dashboard on `http://localhost`, and
    /// a relay no one has filled.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, for a server that bills its projects or not.
    pub fn with_billing_enabled(mut self, billing_enabled: bool) -> Self {
        self.billing_enabled = billing_enabled;
        self
    }

    /// The same, on `postgres`.
    pub fn with_postgres(mut self, postgres: PgPool) -> Self {
        self.postgres = Some(postgres);
        self
    }

    /// The same, with `cache`.
    pub fn with_cache(mut self, cache: Arc<dyn HookCache>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// The same, with the dashboard at `dashboard_url`.
    pub fn with_dashboard_url(mut self, dashboard_url: DashboardUrl) -> Self {
        self.dashboard_url = dashboard_url;
        self
    }

    /// The same, announcing through `access_changes`.
    pub fn with_access_changes(mut self, access_changes: AccessChangeRelay) -> Self {
        self.access_changes = access_changes;
        self
    }

    /// The same, refreshing permissions through `permissions`.
    pub fn with_permissions(mut self, permissions: PermissionRefreshRelay) -> Self {
        self.permissions = permissions;
        self
    }

    /// The same, holding source maps to `limits`.
    pub fn with_source_map_limits(mut self, limits: SourceMapLimits) -> Self {
        self.source_map_limits = limits;
        self
    }

    /// The same, holding a project on the Free plan to `limits`.
    pub fn with_free_plan_limits(mut self, limits: FreePlanLimits) -> Self {
        self.free_plan = limits;
        self
    }

    /// The same, running `app_version`.
    pub fn with_app_version(mut self, app_version: impl Into<String>) -> Self {
        self.app_version = Some(app_version.into());
        self
    }

    /// The same, of a server whose incoming emails are sent to `domain`.
    pub fn with_inbound_email_domain(mut self, domain: Option<String>) -> Self {
        self.inbound_email_domain = domain;
        self
    }

    /// What writes the feeds of records and tells their channels.
    pub(crate) fn record_feeds(&self) -> RecordFeeds {
        let messaging = Arc::new(self.workspace_messaging.clone());
        RecordFeeds::new(self.dashboard_url.clone(), messaging)
    }

    /// The same, posting to the workspaces through `workspace_messaging`.
    pub fn with_workspace_messaging(
        mut self,
        workspace_messaging: WorkspaceMessagingRelay,
    ) -> Self {
        self.workspace_messaging = workspace_messaging;
        self
    }

    /// The same, with products switched off as `server_products` and what an admin saved say.
    pub fn with_server_products(mut self, server_products: ServerProductsSource) -> Self {
        self.server_products = server_products;
        self
    }

    /// The same, the private users' invitations counted and sent through `invitations`.
    pub fn with_private_user_invitations(
        mut self,
        invitations: PrivateUserInvitationsRelay,
    ) -> Self {
        self.private_user_invitations = invitations;
        self
    }

    /// The same, a new status page subscriber's own messages sent through `messages`.
    pub fn with_status_page_subscriber_messages(
        mut self,
        messages: StatusPageSubscriberMessagesRelay,
    ) -> Self {
        self.status_page_subscriber_messages = messages;
        self
    }

    /// The same, holding the webhooks that a project's team writes to `webhook_addresses`.
    pub fn with_webhook_addresses(mut self, webhook_addresses: WebhookAddresses) -> Self {
        self.webhook_addresses = webhook_addresses;
        self
    }

    /// The same, enforcing Enterprise license seat limits through `checker` before creating users.
    pub fn with_seat_limit_checker(mut self, checker: Arc<dyn UserSeatLimitChecker>) -> Self {
        self.seat_limit_checker = Some(checker);
        self
    }

    /// The same, with `server_email` saying whether the server can send email.
    pub fn with_server_email(mut self, server_email: Arc<dyn ServerEmailStatus>) -> Self {
        self.server_email = Some(server_email);
        self
    }

    /// The same, with `records` looking up the TXT record of a domain that is marked as verified.
    pub fn with_domain_txt_records(mut self, records: Arc<dyn DomainTxtRecords>) -> Self {
        self.domain_txt_records = Some(records);
        self
    }

    /// The same, with `features` saying which Enterprise features work now.
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = Some(features);
        self
    }

    /// The same, delegating on-call schedule layer roster refreshes to `refresher` (`A5-T2-06`).
    pub fn with_schedule_roster_refresher(
        mut self,
        refresher: ScheduleRosterRefresherRelay,
    ) -> Self {
        self.schedule_roster_refresher = refresher;
        self
    }

    /// The same, clearing cached on-call readiness answers through `readiness_cache` (#13518, #21210).
    pub fn with_readiness_cache(mut self, readiness_cache: ReadinessCacheInvalidatorRelay) -> Self {
        self.readiness_cache = readiness_cache;
        self
    }

    /// The same, handing off AI first-responder holds through `handoff` when on-call rules stop
    /// holding pages (`A5-T2-05`).
    #[cfg(any(test, feature = "testing"))]
    pub fn with_ai_first_responder_handoff(
        mut self,
        handoff: AiFirstResponderHandoffRelay,
    ) -> Self {
        self.ai_first_responder_handoff = handoff;
        self
    }

    /// The same, announcing released on-call execution logs on record feeds through `relay`.
    pub fn with_on_call_run_feed(mut self, relay: OnCallRunFeedRelay) -> Self {
        self.on_call_run_feed = relay;
        self
    }

    /// The same, with `changes` saying what each version of a workflow changed.
    pub fn with_workflow_changes(mut self, changes: WorkflowChanges) -> Self {
        self.workflow_changes = Some(changes);
        self
    }
}

/// Where the dashboard is: Node's `DatabaseConfig.getDashboardUrl()`,
/// `<HTTP_PROTOCOL>://<HOST>/dashboard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashboardUrl {
    /// The whole URL, without a slash at its end.
    url: String,
}

impl Default for DashboardUrl {
    /// Node's when nothing is set: `http://localhost/dashboard`.
    fn default() -> Self {
        Self::new(false, "localhost")
    }
}

impl DashboardUrl {
    /// The server's, read from `env` as Node reads it: `https` only where `HTTP_PROTOCOL` is
    /// exactly that, else `http`; and `HOST` trimmed, `localhost` where it is empty, as
    /// `ou-config` reads the sign-in page's (`accounts_url`). The server's config says in the
    /// log when `HTTP_PROTOCOL` is neither.
    pub fn from_env(env: &EnvSource) -> Self {
        let is_https = env.http_protocol() == "https";
        Self::new(is_https, env.get("HOST").unwrap_or_default())
    }

    /// The dashboard on `host` (trimmed, `localhost` where it is empty), over `https` or `http`.
    pub fn new(https: bool, host: &str) -> Self {
        let host = Some(js::trim(host))
            .filter(|host| !host.is_empty())
            .unwrap_or("localhost");
        let protocol = if https { "https" } else { "http" };
        Self {
            url: format!("{protocol}://{host}/dashboard"),
        }
    }

    /// The URL: `https://oneuptime.example.com/dashboard`.
    pub fn as_str(&self) -> &str {
        &self.url
    }

    /// A page of the dashboard: Node's `URL.addRoute(route).toString()` on the dashboard's
    /// URL. `route` follows the dashboard's own, with a `/` put before it where it has none,
    /// and each run of slashes in it made one. (Node refuses a route holding a character a
    /// URL's path cannot, which the ids and slugs a hook's links are made of never hold.)
    pub fn add_route(&self, route: &str) -> String {
        let mut url = String::with_capacity(self.url.len() + route.len() + 1);
        url.push_str(&self.url);
        let mut after_slash = false;
        for c in std::iter::once('/').chain(route.chars()) {
            if !(c == '/' && after_slash) {
                url.push(c);
            }
            after_slash = c == '/';
        }
        url
    }
}

impl fmt::Display for DashboardUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{AccessChange, AccessChangeAnnouncer};
    use parking_lot::Mutex;
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The changes it was told, in order.
    #[derive(Default)]
    struct Told(Mutex<Vec<AccessChange>>);

    #[async_trait]
    impl AccessChangeAnnouncer for Told {
        async fn announce(&self, change: AccessChange) {
            self.0.lock().push(change);
        }
    }

    #[test]
    fn the_defaults_are_a_server_with_nothing_set() -> TestResult {
        let deps = ModelHookDeps::new();
        assert!(!deps.billing_enabled);
        assert!(deps.postgres.is_none());
        assert!(deps.cache.is_none());
        assert_eq!(deps.dashboard_url.as_str(), "http://localhost/dashboard");
        assert!(!deps.access_changes.is_filled());
        assert!(!deps.workspace_messaging.is_filled());
        assert_eq!(
            format!("{deps:?}"),
            "ModelHookDeps { billing_enabled: false, postgres: false, cache: false, \
             dashboard_url: DashboardUrl { url: \"http://localhost/dashboard\" }, \
             access_changes: AccessChangeRelay { filled: false }, workspace_messaging: false }"
        );
        Ok(())
    }

    #[tokio::test]
    async fn each_part_is_the_one_given() -> TestResult {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let relay = AccessChangeRelay::new();
        let deps = ModelHookDeps::new()
            .with_billing_enabled(true)
            .with_postgres(pool)
            .with_cache(Arc::new(LocalCacheBackend::new(16)))
            .with_dashboard_url(DashboardUrl::new(true, "oneuptime.example.com"))
            .with_access_changes(relay.clone());
        assert!(deps.billing_enabled);
        assert!(deps.postgres.is_some());
        assert_eq!(
            deps.dashboard_url.as_str(),
            "https://oneuptime.example.com/dashboard"
        );
        assert!(format!("{deps:?}").contains("postgres: true, cache: true"));

        // The cache's keys and locks are both there.
        let cache = deps.cache.clone().ok_or("the cache")?;
        let minute = Duration::from_secs(60);
        cache.set("key", "value".to_string(), minute).await?;
        assert_eq!(cache.get("key").await?, Some("value".to_string()));
        cache.delete("key").await?;
        assert_eq!(cache.get("key").await?, None);
        assert!(cache.acquire("lock", minute).await?.is_some());

        // A change a hook announces goes where the app's relay is filled to, whichever clone
        // was filled.
        let told = Arc::new(Told::default());
        assert!(relay.relay_to(told.clone()));
        deps.clone()
            .access_changes
            .announce(AccessChange::SessionLengthsChanged)
            .await;
        assert_eq!(*told.0.lock(), vec![AccessChange::SessionLengthsChanged]);
        Ok(())
    }

    #[test]
    fn the_dashboard_is_where_node_reads_it_to_be() -> TestResult {
        let read = |pairs: &[(&str, &str)]| {
            DashboardUrl::from_env(&EnvSource::from_pairs(pairs.iter().copied())).to_string()
        };
        assert_eq!(read(&[]), "http://localhost/dashboard");
        assert_eq!(
            read(&[
                ("HTTP_PROTOCOL", "https"),
                ("HOST", " oneuptime.example.com ")
            ]),
            "https://oneuptime.example.com/dashboard"
        );
        // Exactly "https", as Node reads it; a host with a port keeps it.
        assert_eq!(
            read(&[("HTTP_PROTOCOL", "HTTPS"), ("HOST", "localhost:3002")]),
            "http://localhost:3002/dashboard"
        );
        assert_eq!(
            read(&[("HTTP_PROTOCOL", ""), ("HOST", "   ")]),
            "http://localhost/dashboard"
        );
        assert_eq!(DashboardUrl::default(), DashboardUrl::new(false, ""));
        Ok(())
    }

    #[test]
    fn a_page_of_the_dashboard_is_node_s_url_with_the_route_added() -> TestResult {
        let dashboard = DashboardUrl::new(true, "oneuptime.example.com");
        let page = |route: &str| dashboard.add_route(route);
        assert_eq!(
            page("/7d1e/incidents/42"),
            "https://oneuptime.example.com/dashboard/7d1e/incidents/42"
        );
        assert_eq!(
            page("7d1e//incidents///42/"),
            "https://oneuptime.example.com/dashboard/7d1e/incidents/42/"
        );
        assert_eq!(page(""), "https://oneuptime.example.com/dashboard/");
        assert_eq!(page("//"), "https://oneuptime.example.com/dashboard/");
        Ok(())
    }
}
