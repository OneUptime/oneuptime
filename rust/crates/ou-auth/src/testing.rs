//! Runs a router test over each identity store (#13896, feature `testing`):
//! the in-memory one, and the one over Node's PostgreSQL tables, in a
//! database of its own.
//!
//! A test is an `async fn name() -> Result<(), _>` named in
//! [`twin_tests!`](crate::twin_tests), which makes `name::in_memory` and
//! `name::postgres` of it. Its server asks [`store`] for the store of the
//! run it is in.
//!
//! The seeding the tests do (`seed_*`) is kept until the test next reaches
//! the store, then written as Node keeps those rows
//! (`ou_auth::pg_store::testing`). What Node keeps outside its tables is
//! kept here, as the in-memory store keeps it: that a session confirmed it
//! is its person's (Node's cache), a seeded page's address and an OIDC
//! provider's authorization endpoint (read from its discovery document),
//! and the outages a test simulates.

use crate::attribution::SignUpAttribution;
use crate::identity_provider_sign_out::OidcSessionSignIn;
use crate::passkeys::StoredWebAuthnCredential;
use crate::pg_store::{PgIdentityStore, IDENTITY_STORE_UNAVAILABLE_MESSAGE};
use crate::request_origin::SignedInFrom;
use crate::saml::SsoTeamMembershipOutcome;
use crate::server_sending::ServerEmailConfig;
use crate::sso_consent::{AskedConsent, ConsentProvider, ProjectSsoConsent};
use crate::store::{
    ConfirmedEmailChange, CreatePrivateSessionInput, CreateSessionInput, DiscoveredProtocol,
    DiscoveredProvider, EmailVerificationTokenRecord, GlobalAuthSettings, IdentityStore,
    InMemoryIdentityStore, InvitationRecord, OidcProviderConfig, PrivateResourceConfig,
    PrivateResourceDetails, PrivateResourceKind, PrivateSessionClient, PrivateSessionRecord,
    PrivateSsoBinding, PrivateUserLink, PrivateUserRecord, ProjectSignInRule, ResellerRecord,
    SamlProviderConfig, SamlSessionSignIn, SessionRenewal, SessionTimes, SignUpInvitationDetails,
    SsoDomainRecord, StoredPassword, TotpAuthenticatorRecord, UserRecord, UserSessionRecord,
    UserSsoProject, BACKUP_CODES_UNCOUNTED,
};
use crate::{AuthConfig, AuthError};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub type TwinResult = Result<(), Box<dyn std::error::Error>>;

tokio::task_local! {
    static POSTGRES: Option<PgPool>;
}

/// Runs `test` over the in-memory store.
pub async fn in_memory<E: Into<Box<dyn std::error::Error>>>(
    test: impl Future<Output = Result<(), E>>,
) -> TwinResult {
    POSTGRES.scope(None, test).await.map_err(Into::into)
}

/// Runs `test` over Node's tables, in a database made for it and removed
/// after it; skipped where no PostgreSQL is set up for tests.
pub async fn postgres<E: Into<Box<dyn std::error::Error>>>(
    test: impl Future<Output = Result<(), E>>,
) -> TwinResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outcome = POSTGRES.scope(Some(pool.clone()), test).await;
    pool.close().await;
    drop(database);
    outcome.map_err(Into::into)
}

/// The store of the run this is called in, for a server set up as `config`.
pub fn store(config: &AuthConfig) -> Arc<TwinStore> {
    let pool = POSTGRES.try_with(Clone::clone).ok().flatten();
    let memory = InMemoryIdentityStore::new();
    memory.set_environment(config.environment.clone());
    memory.set_billing_enabled(config.is_billing_enabled);
    Arc::new(TwinStore {
        memory,
        postgres: pool.map(|pool| PgIdentityStore::new(pool, config)),
        pending: Mutex::new(Vec::new()),
        writing_seeds: tokio::sync::Mutex::new(()),
        is_config_down: AtomicBool::new(false),
        is_email_config_down: AtomicBool::new(false),
        is_revocation_down: AtomicBool::new(false),
        is_account_store_down: AtomicBool::new(false),
        is_backup_code_store_down: AtomicBool::new(false),
        is_sign_in_history_down: AtomicBool::new(false),
        reauthenticated: Mutex::new(HashSet::new()),
        public_urls: Mutex::new(HashMap::new()),
        authorization_endpoints: Mutex::new(HashMap::new()),
        ending_before_renewal: Mutex::new(None),
        is_password_set_before_sessions: AtomicBool::new(false),
        is_address_proved_first: AtomicBool::new(false),
    })
}

/// Makes `name::in_memory` and `name::postgres` of each test `name`: the
/// test run over each store.
#[macro_export]
macro_rules! twin_tests {
    ($($name:ident),+ $(,)?) => {$(
        mod $name {
            #[tokio::test]
            async fn in_memory() -> $crate::testing::TwinResult {
                $crate::testing::in_memory(super::$name()).await
            }

            #[tokio::test]
            async fn postgres() -> $crate::testing::TwinResult {
                $crate::testing::postgres(super::$name()).await
            }
        }
    )+};
}

#[derive(Debug)]
enum Seed {
    Settings(GlobalAuthSettings),
    ServerEmail(Option<Box<ServerEmailConfig>>),
    Project(String, Vec<String>, Option<usize>),
    ManagesSso(String),
    ProjectBlocked(String, bool),
    Saml(SamlProviderConfig),
    Oidc(OidcProviderConfig),
    KeptToAttachedProjects(String),
    RequiredProvider(String, String),
    SsoDomain(SsoDomainRecord),
    ProjectName(String, String),
    Invitation(InvitationRecord),
    InvitationWithDetails(InvitationRecord, Option<String>, Option<String>),
    Reseller(String, String, String),
    PrivateResource(PrivateResourceConfig),
    PrivateResourceDetails(PrivateResourceDetails),
    RemoveUser(String),
    RemovePrivateUser(String),
    Picture(String),
    SessionTimes(String, SessionTimes),
    PrivateSessionExpiry(PrivateResourceKind, String, DateTime<Utc>),
}

/// The store of one run: in memory, or over Node's tables.
#[derive(Debug)]
pub struct TwinStore {
    memory: InMemoryIdentityStore,
    postgres: Option<PgIdentityStore>,
    pending: Mutex<Vec<Seed>>,
    /// Held while what was seeded is written: a request at the same moment waits for it.
    writing_seeds: tokio::sync::Mutex<()>,
    is_config_down: AtomicBool,
    is_email_config_down: AtomicBool,
    is_revocation_down: AtomicBool,
    is_account_store_down: AtomicBool,
    is_backup_code_store_down: AtomicBool,
    is_sign_in_history_down: AtomicBool,
    reauthenticated: Mutex<HashSet<String>>,
    public_urls: Mutex<HashMap<(PrivateResourceKind, String), String>>,
    authorization_endpoints: Mutex<HashMap<String, String>>,
    ending_before_renewal: Mutex<Option<String>>,
    is_password_set_before_sessions: AtomicBool,
    is_address_proved_first: AtomicBool,
}

/// The password, hashed, that [`TwinStore::set_passwords_before_sessions`] sets: nobody knows it.
pub const SET_MEANWHILE: &str = "a password set meanwhile";

/// What the tests seed, as the in-memory store's `seed_*` take it.
impl TwinStore {
    fn seed(&self, seed: Seed) {
        self.pending.lock().push(seed);
    }

    /// The store over Node's tables, when this run is over them.
    pub fn postgres(&self) -> Option<&PgIdentityStore> {
        self.postgres.as_ref()
    }

    /// The columns of `User` that hold something of `user_id`'s sign-up: where they came from, and
    /// what they said of their company.
    pub async fn kept_of_sign_up(&self, user_id: &str) -> Result<Value, AuthError> {
        self.ready().await?;
        match &self.postgres {
            Some(postgres) => postgres.kept_of_sign_up(user_id).await,
            None => Ok(self.memory.kept_of_sign_up(user_id)),
        }
    }

    /// The accounts whose address the in-memory store was told is verified, in that order.
    pub fn email_verified_events(&self) -> Vec<String> {
        self.memory.email_verified_events()
    }

    pub fn set_global_settings(&self, settings: GlobalAuthSettings) {
        if self.postgres.is_none() {
            return self.memory.set_global_settings(settings);
        }
        self.is_config_down
            .store(settings.simulate_config_outage, Ordering::SeqCst);
        self.seed(Seed::Settings(settings));
    }

    pub fn set_server_email_config(&self, config: Option<ServerEmailConfig>) {
        if self.postgres.is_none() {
            return self.memory.set_server_email_config(config);
        }
        self.seed(Seed::ServerEmail(config.map(Box::new)));
    }

    pub fn seed_project(&self, project_id: &str, team_ids: Vec<String>, seat_limit: Option<usize>) {
        if self.postgres.is_none() {
            return self.memory.seed_project(project_id, team_ids, seat_limit);
        }
        self.seed(Seed::Project(project_id.to_string(), team_ids, seat_limit));
    }

    pub fn seed_project_managing_sign_in_with_sso(&self, project_id: &str) {
        if self.postgres.is_none() {
            return self
                .memory
                .seed_project_managing_sign_in_with_sso(project_id);
        }
        self.seed(Seed::ManagesSso(project_id.to_string()));
    }

    /// Blocks `project_id` as a master admin does, or unblocks it.
    pub fn set_project_blocked(&self, project_id: &str, is_blocked: bool) {
        if self.postgres.is_none() {
            return self.memory.set_project_blocked(project_id, is_blocked);
        }
        self.seed(Seed::ProjectBlocked(project_id.to_string(), is_blocked));
    }

    pub fn seed_saml_provider(&self, provider: SamlProviderConfig) {
        if self.postgres.is_none() {
            return self.memory.seed_saml_provider(provider);
        }
        self.seed(Seed::Saml(provider));
    }

    pub fn seed_oidc_provider(&self, provider: OidcProviderConfig) {
        if self.postgres.is_none() {
            return self.memory.seed_oidc_provider(provider);
        }
        self.authorization_endpoints
            .lock()
            .insert(provider.id.clone(), provider.authorization_endpoint.clone());
        self.seed(Seed::Oidc(provider));
    }

    pub fn seed_sso_domain(&self, record: SsoDomainRecord) {
        if self.postgres.is_none() {
            return self.memory.seed_sso_domain(record);
        }
        self.seed(Seed::SsoDomain(record));
    }

    pub fn name_project(&self, project_id: &str, name: &str) {
        if self.postgres.is_none() {
            return self.memory.name_project(project_id, name);
        }
        self.seed(Seed::ProjectName(project_id.to_string(), name.to_string()));
    }

    pub fn keep_to_attached_projects(&self, provider_id: &str) {
        if self.postgres.is_none() {
            return self.memory.keep_to_attached_projects(provider_id);
        }
        self.seed(Seed::KeptToAttachedProjects(provider_id.to_string()));
    }

    pub fn require_provider(&self, project_id: &str, provider_id: &str) {
        if self.postgres.is_none() {
            return self.memory.require_provider(project_id, provider_id);
        }
        self.seed(Seed::RequiredProvider(
            project_id.to_string(),
            provider_id.to_string(),
        ));
    }

    pub fn seed_invitation(&self, invitation: InvitationRecord) {
        if self.postgres.is_none() {
            return self.memory.seed_invitation(invitation);
        }
        self.seed(Seed::Invitation(invitation));
    }

    pub fn seed_invitation_with_details(
        &self,
        invitation: InvitationRecord,
        inviter_user_id: Option<String>,
        invitee_name: Option<String>,
    ) {
        if self.postgres.is_none() {
            return self.memory.seed_invitation_with_details(
                invitation,
                inviter_user_id,
                invitee_name,
            );
        }
        self.seed(Seed::InvitationWithDetails(
            invitation,
            inviter_user_id,
            invitee_name,
        ));
    }

    pub fn seed_reseller(&self, id: &str, username: &str, password: &str) {
        if self.postgres.is_none() {
            return self.memory.seed_reseller(id, username, password);
        }
        self.seed(Seed::Reseller(
            id.to_string(),
            username.to_string(),
            password.to_string(),
        ));
    }

    pub fn seed_private_resource(&self, config: PrivateResourceConfig) {
        if self.postgres.is_none() {
            return self.memory.seed_private_resource(config);
        }
        self.public_urls.lock().insert(
            (config.kind, config.resource_id.to_ascii_lowercase()),
            config.public_url.clone(),
        );
        self.seed(Seed::PrivateResource(config));
    }

    /// Seeds a private resource with full archived, master-password, logo, and
    /// custom SMTP metadata (#13939).
    pub fn seed_private_resource_details(&self, details: PrivateResourceDetails) {
        if self.postgres.is_none() {
            return self.memory.seed_private_resource_details(details);
        }
        self.public_urls.lock().insert(
            (
                details.config.kind,
                details.config.resource_id.to_ascii_lowercase(),
            ),
            details.config.public_url.clone(),
        );
        self.seed(Seed::PrivateResourceDetails(details));
    }

    /// Keeps a picture an account can show: Node's `User.profilePictureId`
    /// names a `File` row. An account in memory names any picture.
    pub fn seed_picture(&self, file_id: &str) {
        if self.postgres.is_some() {
            self.seed(Seed::Picture(file_id.to_string()));
        }
    }

    /// Removes an account. Node's tables remove what names it with it.
    pub fn remove_user(&self, user_id: &str) {
        if self.postgres.is_none() {
            return self.memory.remove_user(user_id);
        }
        self.seed(Seed::RemoveUser(user_id.to_string()));
    }

    /// Removes a private user. Node's tables remove their sessions with them.
    pub fn remove_private_user(&self, user_id: &str) {
        if self.postgres.is_none() {
            return self.memory.remove_private_user(user_id);
        }
        self.seed(Seed::RemovePrivateUser(user_id.to_string()));
    }

    pub fn simulate_session_revocation_outage(&self, is_down: bool) {
        self.memory.simulate_session_revocation_outage(is_down);
        self.is_revocation_down.store(is_down, Ordering::SeqCst);
    }

    pub fn simulate_server_email_config_outage(&self, is_down: bool) {
        self.memory.simulate_server_email_config_outage(is_down);
        self.is_email_config_down.store(is_down, Ordering::SeqCst);
    }

    pub fn simulate_account_store_outage(&self, is_down: bool) {
        self.memory.simulate_account_store_outage(is_down);
        self.is_account_store_down.store(is_down, Ordering::SeqCst);
    }

    pub fn simulate_backup_code_outage(&self, is_down: bool) {
        self.memory.simulate_backup_code_outage(is_down);
        self.is_backup_code_store_down
            .store(is_down, Ordering::SeqCst);
    }

    /// Whether it cannot be read where an account was signed in to from.
    pub fn simulate_sign_in_history_outage(&self, is_down: bool) {
        self.is_sign_in_history_down
            .store(is_down, Ordering::SeqCst);
    }

    pub fn mark_session_reauthenticated(&self, session_id: &str) {
        self.memory.mark_session_reauthenticated(session_id);
        self.reauthenticated.lock().insert(session_id.to_string());
    }

    /// Moves session `session_id`'s times to `times`.
    pub fn set_session_times(&self, session_id: &str, times: SessionTimes) {
        if self.postgres.is_none() {
            return self.memory.set_session_times(session_id, &times);
        }
        self.seed(Seed::SessionTimes(session_id.to_string(), times));
    }

    /// Moves private session `session_id`'s expiry to `expires_at`.
    pub fn set_private_session_expiry(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        expires_at: DateTime<Utc>,
    ) {
        if self.postgres.is_none() {
            let memory = &self.memory;
            return memory.set_private_session_expiry(session_id, expires_at);
        }
        let seed = Seed::PrivateSessionExpiry(kind, session_id.to_string(), expires_at);
        self.seed(seed);
    }

    /// Ends each session just before it is renewed, for `reason`, as a
    /// sign-out or another refresh at that moment would.
    pub fn end_sessions_before_renewal(&self, reason: &str) {
        *self.ending_before_renewal.lock() = Some(reason.to_string());
    }

    /// Sets a new password of whoever signs in just before their session is made, and ends the
    /// sessions they have, as a reset at that moment would: of an account, and of a private page's
    /// reader.
    pub fn set_passwords_before_sessions(&self, is_set: bool) {
        self.is_password_set_before_sessions
            .store(is_set, Ordering::SeqCst);
    }
}

impl TwinStore {
    /// Has another sign-in of its owner prove the address of an account just before the next one
    /// that does.
    pub fn prove_an_address_first(&self) {
        self.is_address_proved_first.store(true, Ordering::SeqCst);
    }

    async fn set_password_before_session(
        &self,
        store: &dyn IdentityStore,
        user_id: &str,
    ) -> Result<(), AuthError> {
        if !self.is_password_set_before_sessions.load(Ordering::SeqCst) {
            return Ok(());
        }
        let found = store.find_user_by_id(user_id).await?;
        let read = found.ok_or_else(|| AuthError::NotFound(user_id.to_string()))?;
        let mut changed = read.clone();
        changed.password_hash = SET_MEANWHILE.to_string();
        changed.password_salt = Some(Uuid::new_v4().to_string());
        let set = store.set_password_and_end_sessions(&read, &changed, None);
        set.await.map(|_| ())
    }

    async fn set_private_password_before_session(
        &self,
        store: &dyn IdentityStore,
        (kind, user_id): (PrivateResourceKind, &str),
    ) -> Result<(), AuthError> {
        if !self.is_password_set_before_sessions.load(Ordering::SeqCst) {
            return Ok(());
        }
        let in_an_hour = Utc::now() + chrono::Duration::hours(1);
        let link = PrivateUserLink::ResetPassword;
        let asked = store.keep_private_user_link(kind, user_id, link, "a link", in_an_hour);
        let read = asked.await?;
        let read = read.ok_or_else(|| AuthError::NotFound(user_id.to_string()))?;
        let salt = Uuid::new_v4().to_string();
        let set = store.reset_private_user_password(&read, SET_MEANWHILE, &salt);
        set.await.map(|_| ())
    }

    /// The store this run reads and writes, once what was seeded is in it.
    async fn ready(&self) -> Result<&dyn IdentityStore, AuthError> {
        let Some(postgres) = &self.postgres else {
            return Ok(&self.memory);
        };
        let _writing = self.writing_seeds.lock().await;
        let seeds = std::mem::take(&mut *self.pending.lock());
        for seed in seeds {
            let written = match seed {
                Seed::Settings(settings) => postgres.seed_global_settings(&settings).await,
                Seed::ServerEmail(config) => {
                    postgres.seed_server_email_config(config.as_deref()).await
                }
                Seed::Project(project, teams, seats) => {
                    postgres.seed_project(&project, &teams, seats).await
                }
                Seed::ManagesSso(project) => {
                    postgres
                        .seed_project_managing_sign_in_with_sso(&project)
                        .await
                }
                Seed::ProjectBlocked(project, is_blocked) => {
                    postgres.set_project_blocked(&project, is_blocked).await
                }
                Seed::Saml(provider) => postgres.seed_saml_provider(&provider).await,
                Seed::Oidc(provider) => postgres.seed_oidc_provider(&provider).await,
                Seed::KeptToAttachedProjects(provider) => {
                    postgres.keep_to_attached_projects(&provider).await
                }
                Seed::RequiredProvider(project, provider) => {
                    postgres.require_provider(&project, &provider).await
                }
                Seed::SsoDomain(record) => postgres.seed_sso_domain(&record).await,
                Seed::ProjectName(project, name) => postgres.name_project(&project, &name).await,
                Seed::Invitation(invitation) => postgres.seed_invitation(&invitation).await,
                Seed::InvitationWithDetails(invitation, inviter, invitee) => {
                    postgres
                        .seed_invitation_with_details(
                            &invitation,
                            inviter.as_deref(),
                            invitee.as_deref(),
                        )
                        .await
                }
                Seed::Reseller(id, username, password) => {
                    postgres.seed_reseller(&id, &username, &password).await
                }
                Seed::PrivateResource(config) => postgres.seed_private_resource(&config).await,
                Seed::PrivateResourceDetails(details) => {
                    postgres.seed_private_resource_details(&details).await
                }
                Seed::RemoveUser(user) => postgres.remove_user(&user).await,
                Seed::RemovePrivateUser(user) => postgres.remove_private_user(&user).await,
                Seed::Picture(file) => postgres.seed_picture(&file).await,
                Seed::SessionTimes(session, times) => {
                    postgres.set_session_times(&session, &times).await
                }
                Seed::PrivateSessionExpiry(kind, session, expires_at) => {
                    postgres
                        .set_private_session_expiry(kind, &session, expires_at)
                        .await
                }
            };
            // A record whose IDs are not UUIDs cannot be in Node's tables:
            // it is not there to be found.
            if !matches!(written, Err(AuthError::BadData(_))) {
                written?;
            }
        }
        Ok(postgres)
    }

    fn is_postgres_down(&self, flag: &AtomicBool) -> bool {
        self.postgres.is_some() && flag.load(Ordering::SeqCst)
    }

    fn with_endpoint(&self, mut provider: OidcProviderConfig) -> OidcProviderConfig {
        if provider.authorization_endpoint.is_empty() {
            if let Some(endpoint) = self.authorization_endpoints.lock().get(&provider.id) {
                provider.authorization_endpoint = endpoint.clone();
            }
        }
        provider
    }
}

#[async_trait]
impl IdentityStore for TwinStore {
    async fn get_global_settings(&self) -> Result<GlobalAuthSettings, AuthError> {
        if self.is_postgres_down(&self.is_config_down) {
            return Err(AuthError::ServiceUnavailable(
                "Global auth configuration is unavailable.".to_string(),
            ));
        }
        self.ready().await?.get_global_settings().await
    }

    async fn can_send_email_publicly(&self) -> Result<bool, AuthError> {
        if self.is_postgres_down(&self.is_config_down)
            || self.is_postgres_down(&self.is_email_config_down)
        {
            return Err(AuthError::ServiceUnavailable(
                IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string(),
            ));
        }
        self.ready().await?.can_send_email_publicly().await
    }

    async fn instance_saml_signing_key(
        &self,
    ) -> Result<Option<crate::saml::SamlSigningKey>, AuthError> {
        self.ready().await?.instance_saml_signing_key().await
    }

    async fn is_email_known_not_set_up(&self) -> Result<bool, AuthError> {
        if self.is_postgres_down(&self.is_config_down)
            || self.is_postgres_down(&self.is_email_config_down)
        {
            return Ok(false);
        }
        self.ready().await?.is_email_known_not_set_up().await
    }

    async fn is_awaiting_first_account(&self) -> Result<bool, AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The accounts could not be counted.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        self.ready().await?.is_awaiting_first_account().await
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, AuthError> {
        self.ready().await?.find_user_by_email(email).await
    }

    async fn find_user_by_id(&self, user_id: &str) -> Result<Option<UserRecord>, AuthError> {
        self.ready().await?.find_user_by_id(user_id).await
    }

    async fn find_user_by_reset_token(&self, token: &str) -> Result<Option<UserRecord>, AuthError> {
        self.ready().await?.find_user_by_reset_token(token).await
    }

    async fn find_user_by_magic_link_token(
        &self,
        token: &str,
    ) -> Result<Option<UserRecord>, AuthError> {
        self.ready()
            .await?
            .find_user_by_magic_link_token(token)
            .await
    }

    async fn consume_magic_link_token(
        &self,
        user_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        let store = self.ready().await?;
        store
            .consume_magic_link_token(user_id, token_hash, now)
            .await
    }

    async fn update_user(&self, read: &UserRecord, changed: &UserRecord) -> Result<(), AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The account could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        self.ready().await?.update_user(read, changed).await
    }

    async fn update_unproved_user(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
    ) -> Result<(), AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The account could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let store = self.ready().await?;
        store.update_unproved_user(read, changed).await
    }

    async fn set_password_and_end_sessions(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        spends: Option<&str>,
    ) -> Result<bool, AuthError> {
        if self.is_postgres_down(&self.is_revocation_down)
            || self.is_postgres_down(&self.is_account_store_down)
        {
            return Err(AuthError::ServiceUnavailable(
                IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string(),
            ));
        }
        let store = self.ready().await?;
        store
            .set_password_and_end_sessions(read, changed, spends)
            .await
    }

    async fn has_been_signed_in_to(&self, user_id: &str) -> Result<bool, AuthError> {
        self.ready().await?.has_been_signed_in_to(user_id).await
    }

    async fn is_address_unproved(&self, user_id: &str) -> Result<bool, AuthError> {
        self.ready().await?.is_address_unproved(user_id).await
    }

    async fn note_address_proved(&self, user_id: &str) -> Result<(), AuthError> {
        self.ready().await?.note_address_proved(user_id).await
    }

    async fn give_to_owner_of_address(
        &self,
        read: &UserRecord,
        changed: &UserRecord,
        own_app: Option<&str>,
    ) -> Result<bool, AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The account could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let store = self.ready().await?;
        if self.is_address_proved_first.swap(false, Ordering::SeqCst) {
            let mut first = changed.clone();
            first.password_hash = SET_MEANWHILE.to_string();
            store
                .give_to_owner_of_address(read, &first, own_app)
                .await?;
        }
        store.give_to_owner_of_address(read, changed, own_app).await
    }

    async fn end_sign_ins_without_sso(&self, user_id: &str) -> Result<(), AuthError> {
        self.ready().await?.end_sign_ins_without_sso(user_id).await
    }

    async fn signed_in_from(&self, user_id: &str) -> Result<Vec<SignedInFrom>, AuthError> {
        if self.is_sign_in_history_down.load(Ordering::SeqCst) {
            return Err(AuthError::ServiceUnavailable(
                IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string(),
            ));
        }
        self.ready().await?.signed_in_from(user_id).await
    }

    async fn create_first_user(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<Option<UserRecord>, AuthError> {
        self.ready()
            .await?
            .create_first_user(user, attribution)
            .await
    }

    async fn upsert_user(&self, user: UserRecord) -> Result<UserRecord, AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The account could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        self.ready().await?.upsert_user(user).await
    }

    async fn create_user_with_attribution(
        &self,
        user: UserRecord,
        attribution: Option<&SignUpAttribution>,
    ) -> Result<UserRecord, AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The account could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        self.ready()
            .await?
            .create_user_with_attribution(user, attribution)
            .await
    }

    async fn update_user_signup_profile(
        &self,
        user_id: &str,
        profile: &crate::store::SignUpProfile,
    ) -> Result<(), AuthError> {
        self.ready()
            .await?
            .update_user_signup_profile(user_id, profile)
            .await
    }

    async fn find_user_pending_email_change(
        &self,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        self.ready()
            .await?
            .find_user_pending_email_change(user_id)
            .await
    }

    async fn set_user_pending_email_change(
        &self,
        user_id: &str,
        pending_email: Option<&str>,
    ) -> Result<(), AuthError> {
        self.ready()
            .await?
            .set_user_pending_email_change(user_id, pending_email)
            .await
    }

    async fn confirm_user_email_change(
        &self,
        user_id: &str,
        new_email: &str,
    ) -> Result<Option<ConfirmedEmailChange>, AuthError> {
        self.ready()
            .await?
            .confirm_user_email_change(user_id, new_email)
            .await
    }

    async fn upgrade_password_hash(
        &self,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<Option<StoredPassword>, AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The password could not be stored again.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let store = self.ready().await?;
        store
            .upgrade_password_hash(user_id, stored_hash, stored_salt, hash, salt)
            .await
    }

    async fn create_session(
        &self,
        user_id: &str,
        is_global_login: bool,
        user_agent: Option<String>,
        ip_address: Option<String>,
    ) -> Result<UserSessionRecord, AuthError> {
        let store = self.ready().await?;
        store
            .create_session(user_id, is_global_login, user_agent, ip_address)
            .await
    }

    async fn create_session_with_options(
        &self,
        input: CreateSessionInput,
    ) -> Result<UserSessionRecord, AuthError> {
        let store = self.ready().await?;
        self.set_password_before_session(store, &input.user_id)
            .await?;
        store.create_session_with_options(input).await
    }

    async fn find_session_by_id(
        &self,
        session_id: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let found = self.ready().await?.find_session_by_id(session_id).await?;
        let is_confirmed = self.reauthenticated.lock().contains(session_id);
        Ok(found.map(|mut session| {
            if self.postgres.is_some() && is_confirmed {
                session.reauthenticated_at = Some(Utc::now());
            }
            session
        }))
    }

    async fn find_live_session_by_refresh_token(
        &self,
        refresh_token: &str,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let store = self.ready().await?;
        store
            .find_live_session_by_refresh_token(refresh_token)
            .await
    }

    async fn renew_session(
        &self,
        session_id: &str,
        refresh_token: &str,
        renewal: &SessionRenewal,
    ) -> Result<Option<UserSessionRecord>, AuthError> {
        let store = self.ready().await?;
        let ending = self.ending_before_renewal.lock().clone();
        if let Some(reason) = ending {
            store.end_session(session_id, &reason, None).await?;
        }
        store
            .renew_session(session_id, refresh_token, renewal)
            .await
    }

    async fn end_session(
        &self,
        session_id: &str,
        reason: &str,
        last_active_at: Option<DateTime<Utc>>,
    ) -> Result<(), AuthError> {
        let store = self.ready().await?;
        store.end_session(session_id, reason, last_active_at).await
    }

    async fn session_end_reason(&self, refresh_token: &str) -> Result<Option<String>, AuthError> {
        self.ready().await?.session_end_reason(refresh_token).await
    }

    async fn list_user_sessions(&self, user_id: &str) -> Result<Vec<UserSessionRecord>, AuthError> {
        self.ready().await?.list_user_sessions(user_id).await
    }

    async fn revoke_session(
        &self,
        session_id: &str,
        user_id: Option<&str>,
        signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError> {
        if self.is_postgres_down(&self.is_revocation_down) {
            return Err(AuthError::ServiceUnavailable(
                "The session could not be revoked.".to_string(),
            ));
        }
        self.ready()
            .await?
            .revoke_session(session_id, user_id, signed_out_from)
            .await
    }

    async fn revoke_other_sessions(
        &self,
        user_id: &str,
        except_session_id: &str,
        signed_out_from: Option<&str>,
    ) -> Result<usize, AuthError> {
        let store = self.ready().await?;
        store
            .revoke_other_sessions(user_id, except_session_id, signed_out_from)
            .await
    }

    async fn record_session_saml_sign_in(
        &self,
        session_id: &str,
        sign_in: SamlSessionSignIn,
    ) -> Result<(), AuthError> {
        let store = self.ready().await?;
        store.record_session_saml_sign_in(session_id, sign_in).await
    }

    async fn record_session_oidc_sign_in(
        &self,
        session_id: &str,
        sign_in: OidcSessionSignIn,
    ) -> Result<(), AuthError> {
        let store = self.ready().await?;
        store.record_session_oidc_sign_in(session_id, sign_in).await
    }

    async fn forget_identity_provider_sign_out(&self, session_id: &str) -> Result<(), AuthError> {
        let store = self.ready().await?;
        store.forget_identity_provider_sign_out(session_id).await
    }

    async fn list_webauthn_credentials(
        &self,
        user_id: &str,
    ) -> Result<Vec<StoredWebAuthnCredential>, AuthError> {
        self.ready().await?.list_webauthn_credentials(user_id).await
    }

    async fn find_webauthn_credential_by_cred_id(
        &self,
        credential_id: &str,
    ) -> Result<Option<StoredWebAuthnCredential>, AuthError> {
        let store = self.ready().await?;
        store
            .find_webauthn_credential_by_cred_id(credential_id)
            .await
    }

    async fn save_webauthn_credential(
        &self,
        cred: StoredWebAuthnCredential,
    ) -> Result<(), AuthError> {
        self.ready().await?.save_webauthn_credential(cred).await
    }

    async fn set_webauthn_counter(&self, id: &str, counter: u32) -> Result<bool, AuthError> {
        self.ready().await?.set_webauthn_counter(id, counter).await
    }

    async fn list_totp_authenticators(
        &self,
        user_id: &str,
    ) -> Result<Vec<TotpAuthenticatorRecord>, AuthError> {
        self.ready().await?.list_totp_authenticators(user_id).await
    }

    async fn save_totp_authenticator(
        &self,
        authenticator: TotpAuthenticatorRecord,
    ) -> Result<(), AuthError> {
        let store = self.ready().await?;
        store.save_totp_authenticator(authenticator).await
    }

    async fn confirm_totp_authenticator(&self, user_id: &str, id: &str) -> Result<bool, AuthError> {
        let store = self.ready().await?;
        store.confirm_totp_authenticator(user_id, id).await
    }

    async fn delete_unverified_totp_authenticators(&self, user_id: &str) -> Result<(), AuthError> {
        let store = self.ready().await?;
        store.delete_unverified_totp_authenticators(user_id).await
    }

    async fn count_unused_backup_codes(&self, user_id: &str) -> Result<usize, AuthError> {
        if self.is_postgres_down(&self.is_backup_code_store_down) {
            let refusal = BACKUP_CODES_UNCOUNTED.to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        self.ready().await?.count_unused_backup_codes(user_id).await
    }

    async fn add_backup_codes(
        &self,
        user_id: &str,
        code_hashes: &[String],
    ) -> Result<(), AuthError> {
        self.ready()
            .await?
            .add_backup_codes(user_id, code_hashes)
            .await
    }

    async fn consume_backup_code(&self, user_id: &str, code_hash: &str) -> Result<bool, AuthError> {
        self.ready()
            .await?
            .consume_backup_code(user_id, code_hash)
            .await
    }

    async fn find_invitation(&self, token: &str) -> Result<Option<InvitationRecord>, AuthError> {
        self.ready().await?.find_invitation(token).await
    }

    async fn accept_invitation(&self, token: &str, user_id: &str) -> Result<(), AuthError> {
        self.ready().await?.accept_invitation(token, user_id).await
    }

    async fn find_pending_invitations(
        &self,
        email: &str,
    ) -> Result<Vec<InvitationRecord>, AuthError> {
        self.ready().await?.find_pending_invitations(email).await
    }

    async fn projects_manage_sign_in(&self, projects: &HashSet<String>) -> Result<bool, AuthError> {
        self.ready().await?.projects_manage_sign_in(projects).await
    }

    async fn find_user_sso_projects(
        &self,
        user_id: &str,
        limit: usize,
    ) -> Result<Vec<UserSsoProject>, AuthError> {
        self.ready()
            .await?
            .find_user_sso_projects(user_id, limit)
            .await
    }

    async fn find_sign_up_invitation_details(
        &self,
        user_id: &str,
    ) -> Result<Option<SignUpInvitationDetails>, AuthError> {
        self.ready()
            .await?
            .find_sign_up_invitation_details(user_id)
            .await
    }

    async fn save_email_verification_token(
        &self,
        record: EmailVerificationTokenRecord,
    ) -> Result<(), AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The link could not be saved.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        self.ready()
            .await?
            .save_email_verification_token(record)
            .await
    }

    async fn find_email_verification_token(
        &self,
        token: &str,
    ) -> Result<Option<EmailVerificationTokenRecord>, AuthError> {
        self.ready()
            .await?
            .find_email_verification_token(token)
            .await
    }

    async fn email_verification_send_times(
        &self,
        user_id: &str,
        since: DateTime<Utc>,
        limit: usize,
    ) -> Result<Vec<DateTime<Utc>>, AuthError> {
        self.ready()
            .await?
            .email_verification_send_times(user_id, since, limit)
            .await
    }

    async fn delete_email_verification_token(&self, token: &str) -> Result<bool, AuthError> {
        self.ready()
            .await?
            .delete_email_verification_token(token)
            .await
    }

    async fn discover_project_providers(
        &self,
        protocol: DiscoveredProtocol,
        domain: &str,
    ) -> Result<Vec<DiscoveredProvider>, AuthError> {
        self.ready()
            .await?
            .discover_project_providers(protocol, domain)
            .await
    }

    async fn has_enabled_project_sso_providers(&self) -> Result<bool, AuthError> {
        self.ready()
            .await?
            .has_enabled_project_sso_providers()
            .await
    }

    async fn find_project_name(&self, project_id: &str) -> Result<Option<String>, AuthError> {
        self.ready().await?.find_project_name(project_id).await
    }

    async fn find_project_sign_in_rule(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectSignInRule>, AuthError> {
        self.ready()
            .await?
            .find_project_sign_in_rule(project_id)
            .await
    }

    async fn list_global_providers_kept_to_attached_projects(
        &self,
    ) -> Result<HashSet<String>, AuthError> {
        self.ready()
            .await?
            .list_global_providers_kept_to_attached_projects()
            .await
    }

    async fn list_global_saml_providers(&self) -> Result<Vec<SamlProviderConfig>, AuthError> {
        self.ready().await?.list_global_saml_providers().await
    }

    async fn list_global_oidc_providers(&self) -> Result<Vec<OidcProviderConfig>, AuthError> {
        let found = self.ready().await?.list_global_oidc_providers().await?;
        Ok(found.into_iter().map(|p| self.with_endpoint(p)).collect())
    }

    async fn list_scoped_saml_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<SamlProviderConfig>, AuthError> {
        self.ready()
            .await?
            .list_scoped_saml_providers(owner_id)
            .await
    }

    async fn list_scoped_oidc_providers(
        &self,
        owner_id: &str,
    ) -> Result<Vec<OidcProviderConfig>, AuthError> {
        let found = self
            .ready()
            .await?
            .list_scoped_oidc_providers(owner_id)
            .await?;
        Ok(found.into_iter().map(|p| self.with_endpoint(p)).collect())
    }

    async fn find_saml_provider(&self, id: &str) -> Result<Option<SamlProviderConfig>, AuthError> {
        self.ready().await?.find_saml_provider(id).await
    }

    async fn find_oidc_provider(&self, id: &str) -> Result<Option<OidcProviderConfig>, AuthError> {
        let found = self.ready().await?.find_oidc_provider(id).await?;
        Ok(found.map(|p| self.with_endpoint(p)))
    }

    async fn find_saml_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<SamlProviderConfig>, AuthError> {
        let store = self.ready().await?;
        store.find_saml_provider_to_sign_out(id).await
    }

    async fn find_oidc_provider_to_sign_out(
        &self,
        id: &str,
    ) -> Result<Option<OidcProviderConfig>, AuthError> {
        let store = self.ready().await?;
        let found = store.find_oidc_provider_to_sign_out(id).await?;
        Ok(found.map(|p| self.with_endpoint(p)))
    }

    async fn find_oidc_name_claim(&self, id: &str) -> Result<Option<String>, AuthError> {
        self.ready().await?.find_oidc_name_claim(id).await
    }

    async fn get_project_sso_binding(
        &self,
        provider_id: &str,
        user_id: &str,
    ) -> Result<Option<String>, AuthError> {
        let store = self.ready().await?;
        store.get_project_sso_binding(provider_id, user_id).await
    }

    async fn bind_project_sso_identity(
        &self,
        provider_id: &str,
        user_id: &str,
        object_id: &str,
    ) -> Result<bool, AuthError> {
        let store = self.ready().await?;
        store
            .bind_project_sso_identity(provider_id, user_id, object_id)
            .await
    }

    async fn find_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
    ) -> Result<Option<ProjectSsoConsent>, AuthError> {
        let store = self.ready().await?;
        store
            .find_project_sso_consent(project_id, user_id, provider)
            .await
    }

    async fn ask_project_sso_consent(&self, asked: &AskedConsent) -> Result<(), AuthError> {
        self.ready().await?.ask_project_sso_consent(asked).await
    }

    async fn find_asked_project_sso_consent(
        &self,
        token: &str,
    ) -> Result<Option<AskedConsent>, AuthError> {
        let store = self.ready().await?;
        store.find_asked_project_sso_consent(token).await
    }

    async fn give_project_sso_consent(
        &self,
        project_id: &str,
        user_id: &str,
        provider: &ConsentProvider,
        is_second_step_passed: bool,
        spends: Option<&str>,
    ) -> Result<bool, AuthError> {
        let store = self.ready().await?;
        store
            .give_project_sso_consent(project_id, user_id, provider, is_second_step_passed, spends)
            .await
    }

    async fn valid_project_teams(&self, project_id: &str) -> Result<HashSet<String>, AuthError> {
        self.ready().await?.valid_project_teams(project_id).await
    }

    async fn add_user_to_project_teams(
        &self,
        project_id: &str,
        user_id: &str,
        team_ids: &[String],
    ) -> Result<SsoTeamMembershipOutcome, AuthError> {
        let store = self.ready().await?;
        store
            .add_user_to_project_teams(project_id, user_id, team_ids)
            .await
    }

    async fn is_user_managed_by_sso(&self, user: &UserRecord) -> Result<bool, AuthError> {
        self.ready().await?.is_user_managed_by_sso(user).await
    }

    async fn user_projects(&self, user_id: &str) -> Result<HashSet<String>, AuthError> {
        self.ready().await?.user_projects(user_id).await
    }

    async fn has_any_membership(&self, user_id: &str) -> Result<bool, AuthError> {
        self.ready().await?.has_any_membership(user_id).await
    }

    async fn has_any_project_membership(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, AuthError> {
        self.ready()
            .await?
            .has_any_project_membership(project_id, user_id)
            .await
    }

    async fn accept_pending_project_invitations(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, AuthError> {
        self.ready()
            .await?
            .accept_pending_project_invitations(project_id, user_id)
            .await
    }

    async fn find_reseller(&self, reseller_id: &str) -> Result<Option<ResellerRecord>, AuthError> {
        self.ready().await?.find_reseller(reseller_id).await
    }

    async fn update_reseller_password(
        &self,
        reseller_id: &str,
        new_password: &str,
    ) -> Result<(), AuthError> {
        self.ready()
            .await?
            .update_reseller_password(reseller_id, new_password)
            .await
    }

    async fn find_status_page_master_password_hash(
        &self,
        status_page_id: &str,
    ) -> Result<Option<String>, AuthError> {
        self.ready()
            .await?
            .find_status_page_master_password_hash(status_page_id)
            .await
    }

    async fn find_private_resource(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceConfig>, AuthError> {
        let found = self
            .ready()
            .await?
            .find_private_resource(kind, resource_id)
            .await?;
        let seeded = self
            .public_urls
            .lock()
            .get(&(kind, resource_id.to_ascii_lowercase()))
            .cloned();
        Ok(found.map(|mut resource| {
            if let Some(url) = seeded {
                resource.public_url = url;
            }
            resource
        }))
    }

    async fn find_private_resource_details(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
    ) -> Result<Option<PrivateResourceDetails>, AuthError> {
        let found = self
            .ready()
            .await?
            .find_private_resource_details(kind, resource_id)
            .await?;
        let seeded = self
            .public_urls
            .lock()
            .get(&(kind, resource_id.to_ascii_lowercase()))
            .cloned();
        Ok(found.map(|mut details| {
            if let Some(url) = seeded {
                details.config.public_url = url;
            }
            details
        }))
    }

    async fn find_private_user_by_email(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        email: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let store = self.ready().await?;
        store
            .find_private_user_by_email(kind, resource_id, email)
            .await
    }

    async fn find_private_user_by_id(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        self.ready()
            .await?
            .find_private_user_by_id(kind, user_id)
            .await
    }

    async fn find_private_user_by_reset_token(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let store = self.ready().await?;
        store
            .find_private_user_by_reset_token(kind, resource_id, token_hash)
            .await
    }

    async fn consume_private_user_magic_link(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let store = self.ready().await?;
        store
            .consume_private_user_magic_link(kind, resource_id, token_hash, now)
            .await
    }

    async fn upsert_private_user(
        &self,
        user: PrivateUserRecord,
    ) -> Result<PrivateUserRecord, AuthError> {
        self.ready().await?.upsert_private_user(user).await
    }

    async fn private_user_of_provider(
        &self,
        resource: &PrivateResourceConfig,
        email: &str,
    ) -> Result<PrivateUserRecord, AuthError> {
        let store = self.ready().await?;
        store.private_user_of_provider(resource, email).await
    }

    async fn keep_private_user_link(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        link: PrivateUserLink,
        token_hash: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        let store = self.ready().await?;
        store
            .keep_private_user_link(kind, user_id, link, token_hash, expires_at)
            .await
    }

    async fn reset_private_user_password(
        &self,
        read: &PrivateUserRecord,
        hash: &str,
        salt: &str,
    ) -> Result<Option<PrivateUserRecord>, AuthError> {
        if self.is_postgres_down(&self.is_revocation_down) {
            return Err(AuthError::ServiceUnavailable(
                IDENTITY_STORE_UNAVAILABLE_MESSAGE.to_string(),
            ));
        }
        let store = self.ready().await?;
        store.reset_private_user_password(read, hash, salt).await
    }

    async fn upgrade_private_user_password_hash(
        &self,
        kind: PrivateResourceKind,
        user_id: &str,
        stored_hash: &str,
        stored_salt: Option<&str>,
        hash: &str,
        salt: &str,
    ) -> Result<Option<StoredPassword>, AuthError> {
        if self.is_postgres_down(&self.is_account_store_down) {
            let refusal = "The password could not be stored again.".to_string();
            return Err(AuthError::ServiceUnavailable(refusal));
        }
        let store = self.ready().await?;
        store
            .upgrade_private_user_password_hash(kind, user_id, stored_hash, stored_salt, hash, salt)
            .await
    }

    async fn create_private_session(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
    ) -> Result<PrivateSessionRecord, AuthError> {
        let store = self.ready().await?;
        store
            .create_private_session(kind, resource_id, user_id)
            .await
    }

    async fn create_private_session_with_sso(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        user_id: &str,
        sso_binding: Option<PrivateSsoBinding>,
    ) -> Result<PrivateSessionRecord, AuthError> {
        let store = self.ready().await?;
        store
            .create_private_session_with_sso(kind, resource_id, user_id, sso_binding)
            .await
    }

    async fn create_private_session_with_options(
        &self,
        input: CreatePrivateSessionInput,
    ) -> Result<PrivateSessionRecord, AuthError> {
        let store = self.ready().await?;
        self.set_private_password_before_session(store, (input.kind, &input.user_id))
            .await?;
        store.create_private_session_with_options(input).await
    }

    async fn is_private_sign_in_sso_valid(
        &self,
        kind: PrivateResourceKind,
        resource_id: &str,
        sso_binding: Option<&PrivateSsoBinding>,
        issued_at: DateTime<Utc>,
    ) -> Result<bool, AuthError> {
        let store = self.ready().await?;
        store
            .is_private_sign_in_sso_valid(kind, resource_id, sso_binding, issued_at)
            .await
    }

    async fn find_live_private_session(
        &self,
        kind: PrivateResourceKind,
        refresh_token: &str,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let store = self.ready().await?;
        store.find_live_private_session(kind, refresh_token).await
    }

    async fn renew_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        refresh_token: &str,
        client: &PrivateSessionClient,
    ) -> Result<Option<PrivateSessionRecord>, AuthError> {
        let store = self.ready().await?;
        let ending = self.ending_before_renewal.lock().clone();
        if let Some(reason) = ending {
            store.end_private_session(kind, session_id, &reason).await?;
        }
        store
            .renew_private_session(kind, session_id, refresh_token, client)
            .await
    }

    async fn end_private_session(
        &self,
        kind: PrivateResourceKind,
        session_id: &str,
        reason: &str,
    ) -> Result<(), AuthError> {
        let store = self.ready().await?;
        store.end_private_session(kind, session_id, reason).await
    }

    async fn revoke_private_session(
        &self,
        session_id: &str,
        signed_out_from: Option<&str>,
    ) -> Result<bool, AuthError> {
        if self.is_postgres_down(&self.is_revocation_down) {
            return Err(AuthError::ServiceUnavailable(
                "The session could not be revoked.".to_string(),
            ));
        }
        let store = self.ready().await?;
        store
            .revoke_private_session(session_id, signed_out_from)
            .await
    }
}
