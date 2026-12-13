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
//! changes reaches every server, Node's too, the same way (`with_announcements`, and
//! `refresh_permissions_in_project` for the writes that change what someone may do).

mod api_keys;
mod cache;
mod permissions;
mod sso;
mod standing;

use crate::auth::{
    AuthResolver, McpDelegationClaims, ProjectAuthState, ResolvedApiKey, SsoCheckStatus,
    UserSessionClaims,
};
use crate::signing_key::token_signing_key;
use async_trait::async_trait;
use cache::{LoadingCache, TtlCache};
use http::HeaderMap;
use ou_auth::session_length::SessionLengthSource;
use ou_cache::{CacheBackend, CacheError, PubSubBackend};
use ou_db_pg::{
    BillingPlanGateRegistry, DatabaseRequestType, DbError, PlanType, UserGlobalAccessPermission,
    UserTenantAccessPermission,
};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::{Arc, Weak};
use uuid::Uuid;

pub use api_keys::SubscriptionPlan;

/// The channel every server announces access changes on (`RealtimeAccessChanges.CHANNEL`).
pub const ACCESS_CHANGES_CHANNEL: &str = "oneuptime:realtime:access-changes";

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
    api_keys: Mutex<TtlCache<Option<api_keys::FoundApiKey>>>,
    api_key_permissions: Mutex<TtlCache<Vec<ou_db_pg::UserPermission>>>,
    generations: Mutex<TtlCache<String>>,
    last_seen_generations: Mutex<TtlCache<String>>,
    last_used: Mutex<TtlCache<()>>,
    presented: Mutex<TtlCache<()>>,
    keys_stored_as_written: Mutex<Option<(bool, i64)>>,
    /// The plan creating an API key needs (`@TableBillingAccessControl` of `ApiKey`).
    api_key_plan: Option<PlanType>,
    global_permissions: Mutex<TtlCache<UserGlobalAccessPermission>>,
    tenant_permissions: Mutex<TtlCache<UserTenantAccessPermission>>,
    team_ids: Mutex<TtlCache<Vec<String>>>,
    provider_standing: LoadingCache<sso::ProviderStanding>,
    global_trust: LoadingCache<sso::GlobalTrust>,
    global_attachments: LoadingCache<sso::Attachments>,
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
        Self {
            pool,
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
            api_keys: Mutex::new(TtlCache::new(10_000)),
            api_key_permissions: Mutex::new(TtlCache::new(10_000)),
            generations: Mutex::new(TtlCache::new(10_000)),
            last_seen_generations: Mutex::new(TtlCache::new(10_000)),
            last_used: Mutex::new(TtlCache::new(10_000)),
            presented: Mutex::new(TtlCache::new(10_000)),
            keys_stored_as_written: Mutex::new(None),
            api_key_plan: BillingPlanGateRegistry::default()
                .get("ApiKey")
                .and_then(|gate| gate.required_for(DatabaseRequestType::Create)),
            global_permissions: Mutex::new(TtlCache::new(20_000)),
            tenant_permissions: Mutex::new(TtlCache::new(20_000)),
            team_ids: Mutex::new(TtlCache::new(10_000)),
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
    pub fn with_clock(mut self, clock: Arc<dyn AuthClock>) -> Self {
        self.clock = clock;
        self
    }

    /// The token signing key in use (`TokenSigningKey.get()`).
    pub fn signing_key(&self) -> &str {
        &self.signing_key
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// A clock reading for the caches, owned.
    fn clock_fn(&self) -> impl Fn() -> i64 + '_ {
        move || self.clock.now_ms()
    }

    /// Hears the access changes every server announces, and forgets here what each makes
    /// stale, as Node's servers do (`RealtimeAccessChanges.apply`). The task ends with the
    /// subscription, or once the resolver is gone.
    pub async fn listen_for_access_changes(
        self: &Arc<Self>,
        pubsub: &dyn PubSubBackend,
    ) -> Result<tokio::task::JoinHandle<()>, CacheError> {
        let mut messages = pubsub.subscribe(ACCESS_CHANGES_CHANNEL).await?;
        let resolver: Weak<Self> = Arc::downgrade(self);
        Ok(tokio::spawn(async move {
            while let Some(message) = messages.recv().await {
                let Some(resolver) = resolver.upgrade() else {
                    break;
                };
                resolver.apply_access_change(&message);
            }
        }))
    }

    /// Applies one access change, as `RealtimeAccessChanges.receive` does, and answers whether
    /// it did: a message that is not JSON, that this server announced (and so applied when it
    /// did), or whose change is not of a shape `RealtimeAccessChanges.validate` knows, is
    /// ignored.
    pub fn apply_access_change(&self, message: &str) -> bool {
        let Ok(envelope) = serde_json::from_str::<Value>(message) else {
            tracing::warn!("An access change that is not JSON is ignored.");
            return false;
        };
        // An array is an object to JavaScript: Node asks it for its change too.
        if !envelope.is_object() && !envelope.is_array() {
            return false;
        }
        if envelope.get("origin").and_then(Value::as_str) == Some(self.origin.as_str()) {
            return false;
        }
        let Some(change) = AccessChange::of(envelope.get("change")) else {
            tracing::warn!("An access change of an unknown shape is ignored.");
            return false;
        };
        self.apply(change);
        true
    }

    /// `RealtimeAccessChanges.announce` of a `PermissionsChanged`: applied here at once, then
    /// published for every other server. A publish that fails is logged and no more: the write
    /// that made the change does not depend on the channel, and the other servers catch up as
    /// what they keep runs out.
    async fn announce_permissions_changed(&self, user_id: Option<&str>, project_id: Option<&str>) {
        self.apply(AccessChange::PermissionsChanged {
            user_id: user_id.map(str::to_string),
            project_id: project_id.map(str::to_string),
        });
        let Some(announcer) = &self.announcer else {
            return;
        };
        let message = permissions_changed_message(&self.origin, user_id, project_id);
        if let Err(error) = announcer.publish(ACCESS_CHANGES_CHANNEL, message).await {
            tracing::error!(%error, "An access change could not be sent to the other servers; they read it again as what they keep runs out.");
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
            // The lengths are asked of their source on every request; what it keeps of them is
            // its own (`EnterpriseEdition.forgetUserSessionLengths` in Node).
            AccessChange::SessionLengthsChanged => {}
            // What it changes is the live updates' (Node's listener), and the plan read with
            // the project, which is read again within a minute.
            AccessChange::ProjectUsageChanged => {}
            AccessChange::MasterApiKeyChanged => self.master_key.clear(),
        }
    }
}

/// What Node's `RealtimeAccessChanges.publish` sends for a `PermissionsChanged`:
/// `JSON.stringify({ origin, change: { kind, userId, projectId } })`, an id that names nothing
/// left out.
fn permissions_changed_message(
    origin: &str,
    user_id: Option<&str>,
    project_id: Option<&str>,
) -> String {
    let mut change = String::from(r#"{"kind":"PermissionsChanged""#);
    for (name, id) in [("userId", user_id), ("projectId", project_id)] {
        if let Some(id) = id {
            change.push_str(&format!(r#","{name}":{}"#, Value::from(id)));
        }
    }
    format!(
        r#"{{"origin":{},"change":{change}}}}}"#,
        Value::from(origin)
    )
}

/// An access change of a shape Node knows (`RealtimeAccessChanges.validate`): each kind
/// holds to what it names, and to nothing else.
#[derive(Debug, PartialEq, Eq)]
enum AccessChange {
    PermissionsChanged {
        user_id: Option<String>,
        project_id: Option<String>,
    },
    AccountChanged {
        user_id: String,
    },
    SessionsEnded {
        user_id: Option<String>,
        session_ids: Option<Vec<String>>,
    },
    SignInRulesChanged {
        project_id: Option<String>,
    },
    ProjectBlockChanged {
        project_id: String,
    },
    SessionLengthsChanged,
    ProjectUsageChanged,
    MasterApiKeyChanged,
}

impl AccessChange {
    /// `validate`: the change `value` is, or `None` when it is none Node knows.
    fn of(value: Option<&Value>) -> Option<Self> {
        let change = value?.as_object()?;
        let id_text = |value: &Value| {
            value
                .as_str()
                .filter(|id| crate::session_token::is_uuid_text(id))
                .map(str::to_string)
        };
        // An id that may be left out (JSON has no `undefined`, so only a name left out is):
        // `Some(None)` when it is, `None` when what is there is no id.
        let optional_id = |name: &str| match change.get(name) {
            None => Some(None),
            Some(value) => id_text(value).map(Some),
        };
        let required_id = |name: &str| change.get(name).and_then(id_text);
        match change.get("kind")?.as_str()? {
            "PermissionsChanged" => {
                let (user_id, project_id) = (optional_id("userId")?, optional_id("projectId")?);
                (user_id.is_some() || project_id.is_some()).then_some(Self::PermissionsChanged {
                    user_id,
                    project_id,
                })
            }
            "AccountChanged" => Some(Self::AccountChanged {
                user_id: required_id("userId")?,
            }),
            "SessionsEnded" => {
                let user_id = optional_id("userId")?;
                let session_ids = match change.get("sessionIds") {
                    None => None,
                    Some(Value::Array(ids)) => {
                        Some(ids.iter().map(id_text).collect::<Option<Vec<String>>>()?)
                    }
                    Some(_) => return None,
                };
                (user_id.is_some() || session_ids.is_some()).then_some(Self::SessionsEnded {
                    user_id,
                    session_ids,
                })
            }
            "SignInRulesChanged" => Some(Self::SignInRulesChanged {
                project_id: optional_id("projectId")?,
            }),
            "ProjectBlockChanged" => Some(Self::ProjectBlockChanged {
                project_id: required_id("projectId")?,
            }),
            "SessionLengthsChanged" => Some(Self::SessionLengthsChanged),
            "ProjectUsageChanged" => required_id("projectId").map(|_| Self::ProjectUsageChanged),
            "MasterApiKeyChanged" => Some(Self::MasterApiKeyChanged),
            _ => None,
        }
    }
}

#[async_trait]
impl AuthResolver for PgAuthResolver {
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

    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        self.sso_status(user_id, project_id, headers).await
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
    use serde_json::{json, Map};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The change as Node's `validate` gives it back (a `ProjectUsageChanged` without the
    /// project, which nothing here reads).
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
            AccessChange::ProjectUsageChanged => "ProjectUsageChanged",
            AccessChange::MasterApiKeyChanged => "MasterApiKeyChanged",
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
            let mut node = case["node"].clone();
            if node["kind"] == json!("ProjectUsageChanged") {
                node = json!({ "kind": "ProjectUsageChanged" });
            }
            let rust = serde_json::from_str::<Value>(message)
                .ok()
                .filter(|envelope| envelope.is_object() || envelope.is_array())
                .and_then(|envelope| AccessChange::of(envelope.get("change")));
            assert_eq!(
                rust.as_ref().map_or(Value::Null, as_node),
                node,
                "{message}"
            );
        }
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
