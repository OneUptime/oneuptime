//! `PgAuthResolver`: who a request is, read from Node's PostgreSQL tables as Node's
//! middleware and services read them (`UserAuthorization`, `ProjectAuthorization`,
//! `McpDelegationAuthorization`, `AccessTokenService`, `ApiKeyService`,
//! `ApiKeyPermissionService`, `UserService`, `UserSessionService`, `TeamMemberService`,
//! `ProjectService`, `GlobalConfigService`), with the same caches and the same lifetimes: in
//! this process where Node keeps them in its own, and in Valkey where Node keeps them there
//! (the permission sets), in Node's own keys and format, so both apps share them.
//!
//! What another server changes reaches this one as Node's servers hear it: the access changes
//! on `oneuptime:realtime:access-changes` (`listen_for_access_changes`). What a write here
//! changes reaches every server, Node's too, the same way: the write announces it
//! ([`PgAuthResolver::announce`], with `with_announcements`), or has the permissions it
//! changes built again (`refresh_permissions_in_project`, `forget_permissions_in_projects`).
//! What a request read before a change is kept nowhere after it.

mod access;
mod api_keys;
mod cache;
mod last_active;
mod marks;
pub(crate) mod permissions;
mod sso;
mod standing;

use crate::auth::{
    AuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan, ResolvedApiKey,
    SsoCheckStatus, SsoEvidence, SsoShown, UserSessionClaims,
};
use crate::signing_key::token_signing_key;
use async_trait::async_trait;
use cache::{LoadingCache, ReadThrough, TtlCache};
use http::HeaderMap;
use ou_auth::after_answer::AfterAnswer;
use ou_auth::session_length::SessionLengthSource;
use ou_cache::generations::{
    effective_shared_read_ttl, is_pubsub_subscribed, parse_bump_message, CACHE_GENERATIONS_CHANNEL,
};
use ou_cache::{CacheBackend, CacheError, PubSubBackend, PubSubEvent};
use ou_db_pg::{
    BillingPlanGateRegistry, CancelOnTimeoutPool, DatabaseRequestType, DbError, PlanType,
    UserGlobalAccessPermission, UserTenantAccessPermission,
};
use ou_runtime::faults::caught;
use parking_lot::Mutex;
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use uuid::Uuid;

pub use access::heard_access_change;
pub use api_keys::SubscriptionPlan;
pub use marks::PERMISSION_MARK_KEYS_START;
pub use ou_db_pg::{AccessChange, AccessChangeAnnouncer};
pub use permissions::props_of_person_in_project;

/// The channel every server announces access changes on (`RealtimeAccessChanges.CHANNEL`).
pub const ACCESS_CHANGES_CHANNEL: &str = "oneuptime:realtime:access-changes";

/// How long a write waits for Valkey to take each of its access changes. Node's writes never
/// wait (`RealtimeAccessChanges.publish` sends and goes on): a Valkey that does not answer
/// holds a write here no longer than this.
const ANNOUNCE_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// Tells every server on `pubsub`, this one too, of `change`: for what changes access past this
/// server's [`PgAuthResolver`], as a restore does, which replaces the whole database
/// ([`AccessChange::AllAccessChanged`]).
pub async fn announce_access_change(
    pubsub: &dyn PubSubBackend,
    change: AccessChange,
) -> Result<(), CacheError> {
    let origin = Uuid::new_v4().to_string();
    for part in access::split(change) {
        let message = access::message(&part, &origin);
        pubsub.publish(ACCESS_CHANGES_CHANNEL, message).await?;
    }
    Ok(())
}

/// What `McpDelegationAuthorization` answers for a delegation token it cannot use.
const INVALID_DELEGATION_MESSAGE: &str = "The MCP delegation token is invalid or has expired.";

/// The installation's settings the checks depend on, as Node reads them from its environment.
#[derive(Clone, Default)]
pub struct PgAuthSettings {
    /// `ENCRYPTION_SECRET` exactly as set; `None` when unset.
    pub encryption_secret: Option<String>,
    /// `ENCRYPTION_SECRET_PREVIOUS`, while `ENCRYPTION_SECRET` is rotated.
    pub previous_encryption_secret: Option<String>,
    /// `BILLING_ENABLED`.
    pub billing_enabled: bool,
    /// The plans `SUBSCRIPTION_PLAN_*` define (`SubscriptionPlan::from_env`).
    pub subscription_plans: Vec<SubscriptionPlan>,
    /// MCP OAuth delegation is on (`DISABLE_MCP_OAUTH` is not).
    pub mcp_oauth_enabled: bool,
    /// The server runs Enterprise Edition, licensed.
    pub enterprise_edition: bool,
}

impl std::fmt::Debug for PgAuthSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgAuthSettings")
            .field("billing_enabled", &self.billing_enabled)
            .field("mcp_oauth_enabled", &self.mcp_oauth_enabled)
            .field("enterprise_edition", &self.enterprise_edition)
            .finish_non_exhaustive()
    }
}

/// The time the resolver reads, in ms since the epoch.
pub trait AuthClock: Send + Sync {
    /// Now.
    fn now_ms(&self) -> i64;
}

/// The system's clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl AuthClock for SystemClock {
    fn now_ms(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
}

/// [`AuthResolver`] over Node's PostgreSQL tables (see the module).
pub struct PgAuthResolver {
    pool: PgPool,
    timed_pool: CancelOnTimeoutPool,
    settings: PgAuthSettings,
    /// `TokenSigningKey.get()`.
    signing_key: String,
    /// `EncryptionSecret`: `ENCRYPTION_SECRET`, or `"secret"` when unset.
    encryption_secret: String,
    /// `PreviousEncryptionSecret.get()`.
    previous_secret: Option<String>,
    shared_cache: Option<Arc<dyn CacheBackend>>,
    /// Where the access changes made here are announced (`RealtimeAccessChanges.publish`).
    announcer: Option<Arc<dyn PubSubBackend>>,
    /// This server, so that it does not apply its own announcements twice
    /// (`RealtimeAccessChanges.origin`).
    origin: String,
    session_lengths: Option<Arc<dyn SessionLengthSource>>,
    clock: Arc<dyn AuthClock>,
    accounts: LoadingCache<standing::AccountStanding>,
    sessions: LoadingCache<standing::SessionStanding>,
    projects: LoadingCache<Option<standing::ProjectAccess>>,
    require_sso: LoadingCache<bool>,
    master_key: LoadingCache<api_keys::MasterKeyConfig>,
    master_admin: LoadingCache<Option<String>>,
    api_keys: ReadThrough<Option<api_keys::FoundApiKey>>,
    api_key_permissions: ReadThrough<Vec<ou_db_pg::UserPermission>>,
    generations: ReadThrough<String>,
    last_seen_generations: Mutex<TtlCache<String>>,
    /// Explicit per-resolver override for shared generation TTL in milliseconds,
    /// when [`Self::with_shared_read_ttl`] was called; otherwise dynamically follows
    /// `ou_cache::generations::effective_shared_read_ttl` (30 s while subscribed to
    /// `oneuptime:cache-generations:bump`, 1 s otherwise, or `CACHE_GENERATIONS_SHARED_READ_TTL_MS`).
    explicit_shared_read_ttl_ms: Option<i64>,
    /// Whether this resolver is actively subscribed to `oneuptime:cache-generations:bump`
    /// via [`Self::listen_for_generation_bumps`].
    generations_pubsub_subscribed: AtomicBool,
    last_used: Mutex<TtlCache<()>>,
    /// The people and projects whose "last active" is recent, and the writes of it under way.
    last_active: Arc<Mutex<TtlCache<()>>>,
    activity: AfterAnswer,
    presented: Mutex<TtlCache<()>>,
    keys_stored_as_written: Mutex<Option<(bool, i64)>>,
    /// The plan creating an API key needs (`@TableBillingAccessControl` of `ApiKey`).
    api_key_plan: Option<PlanType>,
    global_permissions: ReadThrough<UserGlobalAccessPermission>,
    tenant_permissions: ReadThrough<UserTenantAccessPermission>,
    team_ids: ReadThrough<Vec<String>>,
    provider_standing: LoadingCache<sso::ProviderStanding>,
    global_trust: LoadingCache<sso::GlobalTrust>,
    global_attachments: LoadingCache<sso::Attachments>,
}

/// `duration` in whole milliseconds, as the caches here count time.
fn duration_ms(duration: std::time::Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

impl std::fmt::Debug for PgAuthResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgAuthResolver")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl PgAuthResolver {
    /// A resolver reading `pool`, signing and checking with the installation's token signing
    /// key (`TokenSigningKey.get()`: `ENCRYPTION_SECRET` when it is the operator's own, else
    /// the `InstanceTokenSigningKey` row, made if no app has made it yet).
    pub async fn new(pool: PgPool, settings: PgAuthSettings) -> Result<Self, DbError> {
        let signing_key = token_signing_key(&pool, settings.encryption_secret.as_deref()).await?;
        Ok(Self::with_signing_key(pool, settings, signing_key))
    }

    /// A resolver checking tokens with `signing_key`, found already.
    pub fn with_signing_key(pool: PgPool, settings: PgAuthSettings, signing_key: String) -> Self {
        let encryption_secret = settings
            .encryption_secret
            .clone()
            .filter(|secret| !secret.is_empty())
            .unwrap_or_else(|| "secret".to_string());
        let previous_secret = settings
            .previous_encryption_secret
            .clone()
            .filter(|previous| !previous.is_empty() && *previous != encryption_secret);
        let timed_pool = CancelOnTimeoutPool::from_process_default(pool.clone());
        Self {
            pool,
            timed_pool,
            settings,
            signing_key,
            encryption_secret,
            previous_secret,
            shared_cache: None,
            announcer: None,
            origin: Uuid::new_v4().to_string(),
            session_lengths: None,
            clock: Arc::new(SystemClock),
            accounts: LoadingCache::new(10_000),
            sessions: LoadingCache::new(10_000),
            projects: LoadingCache::new(10_000),
            require_sso: LoadingCache::new(1),
            master_key: LoadingCache::new(1),
            master_admin: LoadingCache::new(1),
            api_keys: ReadThrough::new(10_000),
            api_key_permissions: ReadThrough::new(10_000),
            generations: ReadThrough::new(10_000),
            last_seen_generations: Mutex::new(TtlCache::new(10_000)),
            explicit_shared_read_ttl_ms: None,
            generations_pubsub_subscribed: AtomicBool::new(false),
            last_used: Mutex::new(TtlCache::new(10_000)),
            last_active: Arc::new(Mutex::new(TtlCache::new(20_000))),
            activity: AfterAnswer::default(),
            presented: Mutex::new(TtlCache::new(10_000)),
            keys_stored_as_written: Mutex::new(None),
            api_key_plan: BillingPlanGateRegistry::default()
                .get("ApiKey")
                .and_then(|gate| gate.required_for(DatabaseRequestType::Create)),
            global_permissions: ReadThrough::new(20_000),
            tenant_permissions: ReadThrough::new(20_000),
            team_ids: ReadThrough::new(10_000),
            provider_standing: LoadingCache::new(10_000),
            global_trust: LoadingCache::new(10_000),
            global_attachments: LoadingCache::new(10_000),
        }
    }

    /// Keeps the permission sets in `cache` (Valkey) as Node keeps them, shared with Node's
    /// servers, and reads the generations of API keys' permissions there.
    pub fn with_shared_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.shared_cache = Some(cache);
        self
    }

    /// Announces on `pubsub` (Valkey) the access changes made here, as Node's servers announce
    /// theirs (`RealtimeAccessChanges.announce`): every server, Node's and this app's, forgets
    /// at once what each change makes stale.
    pub fn with_announcements(mut self, pubsub: Arc<dyn PubSubBackend>) -> Self {
        self.announcer = Some(pubsub);
        self
    }

    /// Ends sessions by the lengths `source` gives (Enterprise Edition): the server's own
    /// source, which its identity routes read too (`ou_auth::session_length`). Without one,
    /// sessions are held to no length, as on the Community Edition.
    pub fn with_session_lengths(mut self, source: Arc<dyn SessionLengthSource>) -> Self {
        self.session_lengths = Some(source);
        self
    }

    /// Reads the time from `clock`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_clock(mut self, clock: Arc<dyn AuthClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Goes by a generation of API key permissions it read from Valkey for
    /// `ttl`, rather than what the server set
    /// (`CACHE_GENERATIONS_SHARED_READ_TTL_MS`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_shared_read_ttl(mut self, ttl: std::time::Duration) -> Self {
        self.explicit_shared_read_ttl_ms = Some(duration_ms(ttl));
        self
    }

    /// Whether this resolver is currently hearing cache-generation bumps over Pub/Sub.
    pub fn is_generations_pubsub_subscribed(&self) -> bool {
        self.generations_pubsub_subscribed.load(Ordering::Acquire) || is_pubsub_subscribed()
    }

    /// Effective shared-read TTL in milliseconds for API-key permission generations
    /// (30 s while subscribed to `oneuptime:cache-generations:bump`, 1 s otherwise,
    /// or explicit override).
    pub(crate) fn effective_generation_read_ttl_ms(&self) -> i64 {
        self.explicit_shared_read_ttl_ms.unwrap_or_else(|| {
            duration_ms(effective_shared_read_ttl(
                self.is_generations_pubsub_subscribed(),
            ))
        })
    }

    /// Subscribes to `oneuptime:cache-generations:bump` (`CacheGenerations.PUBSUB_CHANNEL`)
    /// so API-key permission generations are kept for 30 s (`CACHE_GENERATIONS_PUBSUB_SHARED_READ_TTL_MS`)
    /// while subscribed and immediately updated on cross-pod bumps, falling back to 1 s polling
    /// if the subscription drops (#14065).
    pub async fn listen_for_generation_bumps(
        self: &Arc<Self>,
        pubsub: &dyn PubSubBackend,
    ) -> Result<tokio::task::JoinHandle<()>, CacheError> {
        let mut events = pubsub.subscribe_events(CACHE_GENERATIONS_CHANNEL).await?;
        self.clear_remembered_generations();
        self.generations_pubsub_subscribed
            .store(true, Ordering::Release);
        let resolver: Weak<Self> = Arc::downgrade(self);
        Ok(tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(resolver) = resolver.upgrade() else {
                    return;
                };
                let _ = caught(async {
                    match event {
                        PubSubEvent::Message(message) => {
                            resolver.apply_generation_bump(&message);
                        }
                        // What was told meanwhile is not told again.
                        PubSubEvent::ResyncRequired => resolver.clear_remembered_generations(),
                    }
                })
                .await;
            }
            if let Some(resolver) = resolver.upgrade() {
                resolver
                    .generations_pubsub_subscribed
                    .store(false, Ordering::Release);
                resolver.clear_remembered_generations();
            }
        }))
    }

    /// Applies a single `[namespace, key, token]` bump message from
    /// `oneuptime:cache-generations:bump` if it matches API key permissions and
    /// this resolver tracks `key` (Node's `CacheGenerations.applyRemoteBump`).
    pub fn apply_generation_bump(&self, message: &str) -> bool {
        let Some((namespace, key, token)) = parse_bump_message(message) else {
            return false;
        };
        if namespace != api_keys::GENERATION_NAMESPACE {
            return false;
        }
        let now_ms = self.now_ms();
        let ttl_ms = self.effective_generation_read_ttl_ms();
        let mut last_seen = self.last_seen_generations.lock();
        let tracked =
            self.generations.get(&key, now_ms).is_some() || last_seen.get(&key, now_ms).is_some();
        // A read under way may find the generation before this one: it is not kept.
        self.generations.forget(&key);
        if !tracked {
            return false;
        }
        let begun = self.generations.begin();
        self.generations
            .keep(begun, &key, token.clone(), ttl_ms, now_ms);
        last_seen.set(&key, token, api_keys::GENERATION_TTL_MS, now_ms);
        true
    }

    fn clear_remembered_generations(&self) {
        self.generations.clear();
    }

    /// The token signing key in use (`TokenSigningKey.get()`).
    pub fn signing_key(&self) -> &str {
        &self.signing_key
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// A clock reading for the caches, owned.
    fn clock_fn(&self) -> impl Fn() -> i64 + Send + 'static {
        let clock = Arc::clone(&self.clock);
        move || clock.now_ms()
    }

    /// Hears the access changes every server announces, and forgets here what each makes
    /// stale, as Node's servers do (`RealtimeAccessChanges.apply`); everything it keeps, when
    /// some may have been missed. The task ends with the subscription, or once the resolver is
    /// gone.
    pub async fn listen_for_access_changes(
        self: &Arc<Self>,
        pubsub: &dyn PubSubBackend,
    ) -> Result<tokio::task::JoinHandle<()>, CacheError> {
        let mut events = pubsub.subscribe_events(ACCESS_CHANGES_CHANNEL).await?;
        let resolver: Weak<Self> = Arc::downgrade(self);
        Ok(tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(resolver) = resolver.upgrade() else {
                    break;
                };
                let _ = caught(async {
                    match event {
                        PubSubEvent::Message(message) => {
                            resolver.apply_access_change(&message);
                        }
                        // What was told meanwhile is not told again.
                        PubSubEvent::ResyncRequired => {
                            resolver.apply(AccessChange::AllAccessChanged);
                        }
                    }
                })
                .await;
            }
        }))
    }

    /// Applies one access change, as `RealtimeAccessChanges.receive` does, and answers whether
    /// it did: a message that is not JSON, that this server announced (and so applied when it
    /// did), or whose change is not of a shape `RealtimeAccessChanges.validate` knows, is
    /// ignored.
    pub fn apply_access_change(&self, message: &str) -> bool {
        let Some(change) = heard_access_change(message, Some(&self.origin)) else {
            return false;
        };
        self.apply(change);
        true
    }

    /// `RealtimeAccessChanges.announce`: what a write that changes access does once it is done.
    /// The change applies here at once, then goes to every other server, Node's too, on
    /// `oneuptime:realtime:access-changes`, as Node's message (`{ origin, change }`); a
    /// `SessionsEnded` that names more than 500 sessions goes in several. It never fails the
    /// write: a message Valkey does not take, or not within a second, is logged, and the other
    /// servers catch up as what they keep runs out. Without [`Self::with_announcements`], it
    /// applies here only.
    pub async fn announce(&self, change: AccessChange) {
        for part in access::split(change) {
            let message = access::message(&part, &self.origin);
            self.apply(part);
            let Some(announcer) = &self.announcer else {
                continue;
            };
            let sent = tokio::time::timeout(
                ANNOUNCE_WAIT,
                announcer.publish(ACCESS_CHANGES_CHANNEL, message),
            )
            .await
            .unwrap_or_else(|_| Err(CacheError::Backend("Valkey did not answer".to_string())));
            if let Err(error) = sent {
                tracing::error!(%error, "An access change could not be sent to the other servers; they read it again as what they keep runs out.");
            }
        }
    }

    /// `RealtimeAccessChanges.apply`: what a change makes stale here, forgotten.
    fn apply(&self, change: AccessChange) {
        match change {
            AccessChange::PermissionsChanged {
                user_id,
                project_id,
            } => self.forget_permissions(user_id.as_deref(), project_id.as_deref()),
            AccessChange::AccountChanged { user_id } => self.forget_account(&user_id),
            AccessChange::SessionsEnded {
                user_id,
                session_ids,
            } => self.forget_ended_sessions(
                user_id.as_deref(),
                session_ids.as_deref().unwrap_or_default(),
            ),
            AccessChange::SignInRulesChanged { project_id } => {
                self.forget_sign_in_rules(project_id.as_deref());
            }
            AccessChange::ProjectBlockChanged { project_id } => {
                self.projects.forget(&project_id.to_lowercase());
            }
            // The lengths are asked of their source on every request: it forgets what it keeps
            // of them (`EnterpriseEdition.forgetUserSessionLengths`).
            AccessChange::SessionLengthsChanged => {
                if let Some(source) = &self.session_lengths {
                    source.forget_user_session_lengths();
                }
            }
            // What it changes is the live updates' (Node's listener), and the plan read with
            // the project, which is read again within a minute.
            AccessChange::ProjectUsageChanged { .. } => {}
            AccessChange::MasterApiKeyChanged => self.master_key.clear(),
            AccessChange::AllAccessChanged => self.forget_everything(),
        }
    }

    /// Forgets all that is kept here of who may do what.
    fn forget_everything(&self) {
        self.accounts.clear();
        self.sessions.clear();
        self.projects.clear();
        self.require_sso.clear();
        self.master_key.clear();
        self.master_admin.clear();
        self.provider_standing.clear();
        self.global_trust.clear();
        self.global_attachments.clear();
        self.global_permissions.clear();
        self.tenant_permissions.clear();
        self.team_ids.clear();
        self.generations.clear();
        self.api_keys.clear();
        self.api_key_permissions.clear();
        *self.keys_stored_as_written.lock() = None;
        if let Some(source) = &self.session_lengths {
            source.forget_user_session_lengths();
        }
    }
}

#[async_trait]
impl AccessChangeAnnouncer for PgAuthResolver {
    async fn announce(&self, change: AccessChange) {
        PgAuthResolver::announce(self, change).await;
    }
}

#[async_trait]
impl AuthResolver for PgAuthResolver {
    fn person_is_active(&self, user_id: &str) {
        self.mark_active(last_active::Whose::Person, user_id);
    }

    fn project_is_active(&self, project_id: &str) {
        self.mark_active(last_active::Whose::Project, project_id);
    }

    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.settings.mcp_oauth_enabled
    }

    async fn is_enterprise_edition(&self) -> bool {
        self.settings.enterprise_edition
    }

    /// `McpDelegationToken.verify`: a `v1.` token signed under the delegation purpose's key.
    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError> {
        let claims =
            ou_security::verify_mcp_delegation_token(raw_token, &self.signing_key, self.now_ms())
                .ok_or_else(|| DbError::NotAuthenticated(INVALID_DELEGATION_MESSAGE.to_string()))?;
        Ok(McpDelegationClaims {
            grant_id: claims.grant_id,
            client_id: claims.client_id,
            client_name: claims.client_name,
            user_id: claims.user_id,
            project_id: claims.project_id,
            can_write: claims.can_write,
        })
    }

    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        self.resolve_api_key_as_node(key_uuid).await
    }

    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError> {
        self.read_request_session(raw_token).await
    }

    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        Ok(self.account_standing(user_id).await?.is_blocked)
    }

    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        self.project_state(project_id).await
    }

    async fn get_current_plan(&self, project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        if !self.settings.billing_enabled {
            return Ok(None);
        }
        Ok(Some(self.current_plan(project_id).await?))
    }

    fn access_changed(&self, change: &AccessChange) {
        self.apply(change.clone());
    }

    /// The project's plan is read with the project, and kept with it a minute: the project is
    /// read again on its next request.
    async fn forget_current_plan(&self, project_id: &str) {
        self.projects.forget(&project_id.to_lowercase());
    }

    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        self.sso_status(user_id, project_id, headers).await
    }

    async fn sso_shown(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoShown, DbError> {
        self.sign_in_shown(user_id, project_id, headers).await
    }

    async fn is_sso_satisfied_by(
        &self,
        user_id: &str,
        project_id: &str,
        evidence: Option<&SsoEvidence>,
    ) -> Result<bool, DbError> {
        self.is_evidence_satisfied(user_id, project_id, evidence)
            .await
    }

    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        self.global_permission(user_id).await
    }

    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        self.tenant_permission(user_id, project_id).await
    }

    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        self.team_ids_of(user_id, project_id).await
    }
}

/// What the unit tests of these modules share.
#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::time::Duration;

    /// A resolver whose database is gone: every query fails at once.
    pub(crate) async fn unreachable(
        settings: PgAuthSettings,
    ) -> Result<PgAuthResolver, sqlx::Error> {
        let pool = PgPool::connect_lazy("postgres://nobody@localhost:1/none")?;
        pool.close().await;
        Ok(PgAuthResolver::with_signing_key(
            pool,
            settings,
            "test-signing-key".to_string(),
        ))
    }

    /// A clock the test sets.
    pub(crate) struct TestClock(AtomicI64);

    impl TestClock {
        pub(crate) fn at(now_ms: i64) -> Arc<Self> {
            Arc::new(Self(AtomicI64::new(now_ms)))
        }

        pub(crate) fn set(&self, now_ms: i64) {
            self.0.store(now_ms, Ordering::SeqCst);
        }
    }

    impl AuthClock for TestClock {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// A Valkey that holds what the test gives it, and fails what the test says.
    #[derive(Default)]
    pub(crate) struct ScriptedCache {
        values: Mutex<HashMap<String, String>>,
        pub(crate) fails_reads: AtomicBool,
        pub(crate) fails_deletes: AtomicBool,
    }

    impl ScriptedCache {
        pub(crate) fn holding(key: &str, value: &str) -> Arc<Self> {
            let cache = Self::default();
            cache
                .values
                .lock()
                .insert(key.to_string(), value.to_string());
            Arc::new(cache)
        }

        pub(crate) fn has(&self, key: &str) -> bool {
            self.values.lock().contains_key(key)
        }
    }

    fn refused() -> CacheError {
        CacheError::Backend("refused".to_string())
    }

    #[async_trait]
    impl CacheBackend for ScriptedCache {
        async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
            if self.fails_reads.load(Ordering::SeqCst) {
                return Err(refused());
            }
            Ok(self.values.lock().get(key).cloned())
        }

        async fn set(&self, key: &str, value: String, _ttl: Duration) -> Result<(), CacheError> {
            self.values.lock().insert(key.to_string(), value);
            Ok(())
        }

        async fn delete(&self, key: &str) -> Result<(), CacheError> {
            if self.fails_deletes.load(Ordering::SeqCst) {
                return Err(refused());
            }
            self.values.lock().remove(key);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_auth::session_length::SessionLengths;
    use ou_auth::AuthError;
    use serde_json::{json, Map, Value};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The change as Node's `validate` gives it back.
    fn as_node(change: &AccessChange) -> Value {
        let mut out = Map::new();
        let mut put = |name: &str, value: Option<Value>| {
            if let Some(value) = value {
                out.insert(name.to_string(), value);
            }
        };
        let kind = match change {
            AccessChange::PermissionsChanged {
                user_id,
                project_id,
            } => {
                put("userId", user_id.clone().map(Value::from));
                put("projectId", project_id.clone().map(Value::from));
                "PermissionsChanged"
            }
            AccessChange::AccountChanged { user_id } => {
                put("userId", Some(Value::from(user_id.as_str())));
                "AccountChanged"
            }
            AccessChange::SessionsEnded {
                user_id,
                session_ids,
            } => {
                put("userId", user_id.clone().map(Value::from));
                put("sessionIds", session_ids.clone().map(Value::from));
                "SessionsEnded"
            }
            AccessChange::SignInRulesChanged { project_id } => {
                put("projectId", project_id.clone().map(Value::from));
                "SignInRulesChanged"
            }
            AccessChange::ProjectBlockChanged { project_id } => {
                put("projectId", Some(Value::from(project_id.as_str())));
                "ProjectBlockChanged"
            }
            AccessChange::SessionLengthsChanged => "SessionLengthsChanged",
            AccessChange::ProjectUsageChanged { project_id } => {
                put("projectId", Some(Value::from(project_id.as_str())));
                "ProjectUsageChanged"
            }
            AccessChange::MasterApiKeyChanged => "MasterApiKeyChanged",
            AccessChange::AllAccessChanged => "AllAccessChanged",
        };
        out.insert("kind".to_string(), Value::from(kind));
        Value::Object(out)
    }

    #[test]
    fn access_changes_are_read_as_nodes_validate_reads_them() -> TestResult {
        let answers: Value = serde_json::from_str(&std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/node_answers.json"
        ))?)?;
        let cases = answers["accessChanges"]
            .as_array()
            .ok_or("no access changes")?;
        assert!(cases.len() > 40);
        for case in cases {
            let message = case["message"].as_str().ok_or("no message")?;
            let node = case["node"].clone();
            let rust = heard_access_change(message, None);
            assert_eq!(
                rust.as_ref().map_or(Value::Null, as_node),
                node,
                "{message}"
            );
        }
        Ok(())
    }

    #[test]
    fn an_access_change_names_ids_in_the_form_object_id_takes() {
        let heard = |change: Value| {
            let message = json!({ "origin": "another-server", "change": change });
            heard_access_change(&message.to_string(), None)
        };
        let account = |user_id: &str| heard(json!({ "kind": "AccountChanged", "userId": user_id }));
        let user = "a0000000-0000-4000-8000-00000000000a";
        assert!(account(user).is_some());
        assert!(account(&user.to_ascii_uppercase()).is_some());
        // `ObjectID.isValidUUID` takes the form with hyphens and no other.
        for other_form in [
            user.replace('-', ""),
            format!("{{{user}}}"),
            format!("urn:uuid:{user}"),
        ] {
            assert!(account(&other_form).is_none(), "{other_form}");
            for change in [
                json!({ "kind": "SessionsEnded", "sessionIds": [other_form] }),
                json!({ "kind": "ProjectUsageChanged", "projectId": other_form }),
            ] {
                assert!(heard(change).is_none(), "{other_form}");
            }
        }
    }

    /// Lengths that count how often they were asked, and told to forget what they keep.
    #[derive(Debug, Default)]
    struct CountsForgets {
        asks: std::sync::atomic::AtomicUsize,
        forgets: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl SessionLengthSource for CountsForgets {
        async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
            self.asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(None)
        }

        fn forget_user_session_lengths(&self) {
            self.forgets
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn a_change_to_the_session_lengths_is_forgotten_by_their_source() -> TestResult {
        let heard = r#"{"origin":"another server","change":{"kind":"SessionLengthsChanged"}}"#;
        let pool = PgPool::connect_lazy("postgres://nobody@localhost:1/none")?;
        let without = PgAuthResolver::with_signing_key(
            pool.clone(),
            PgAuthSettings::default(),
            "key".to_string(),
        );
        assert!(without.apply_access_change(heard));
        let source = Arc::new(CountsForgets::default());
        let resolver =
            PgAuthResolver::with_signing_key(pool, PgAuthSettings::default(), "key".to_string())
                .with_session_lengths(source.clone());
        let forgets = || source.forgets.load(std::sync::atomic::Ordering::SeqCst);
        let asks = || source.asks.load(std::sync::atomic::Ordering::SeqCst);
        // Heard from another server, as `RealtimeAccessChanges` applies it.
        assert!(resolver.apply_access_change(heard));
        assert_eq!(forgets(), 1);
        // Made here: applied here before it is told to the others.
        resolver.announce(AccessChange::SessionLengthsChanged).await;
        assert_eq!(forgets(), 2);
        // Forgetting reads nothing: the next ask is what reads them again.
        assert_eq!(asks(), 0);
        assert_eq!(source.user_session_lengths().await?, None);
        assert_eq!(asks(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn settings_and_the_resolver_show_no_secret_when_printed() -> TestResult {
        let settings = PgAuthSettings {
            encryption_secret: Some("printed-nowhere".to_string()),
            ..PgAuthSettings::default()
        };
        let printed = format!("{settings:?}");
        assert!(printed.contains("billing_enabled") && !printed.contains("printed-nowhere"));
        let pool = PgPool::connect_lazy("postgres://nobody@localhost:1/none")?;
        let resolver = PgAuthResolver::with_signing_key(pool, settings, "key".to_string());
        let printed = format!("{resolver:?}");
        assert!(printed.contains("PgAuthResolver") && !printed.contains("printed-nowhere"));
        let now = SystemClock.now_ms();
        assert!(now > 1_700_000_000_000, "{now}");
        Ok(())
    }
}
