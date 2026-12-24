//! The Identity feature set (`packages/App/FeatureSet/Identity`): sign-up,
//! sign-in, sessions, passkeys, SSO and the status page's, dashboards' and
//! forms' private users, on Node's own PostgreSQL tables through ou-auth's
//! `PgIdentityStore`.
//!
//! What has to be the same on every replica is kept in Valkey in HA mode, or
//! in-process via [`ou_cache::LocalCacheBackend`] in single-node mode: the
//! passkey challenges, the credential routes' attempt counts and the counts of
//! the emails sent to an address a caller names.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use chrono::Utc;
use ou_auth::account_mail::AccountMailer;
use ou_auth::attempt_limits::AttemptLimits;
use ou_auth::attribution::SignUpAttribution;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::failed_sign_ins::{FailedSignInCache, FailedSignIns};
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_auth::oidc::{GoogleSignInConfig, MicrosoftSignInConfig, SsrfGuardedOidcHttpFetcher};
use ou_auth::passkeys::CacheChallengeStore;
use ou_auth::pg_store::{AccountCreatedObserver, PgIdentityStore};
use ou_auth::private_user_invitations::IdentityPrivateUserInvitations;
use ou_auth::router::{
    build_identity_router, CreatedUserEvent, IdentityAppState, SsoInviteMessageSource,
    UserCreatedObserver,
};
use ou_auth::server_sending::SeatLimitChecker;
use ou_auth::store::{IdentityStore, UserRecord};
use ou_auth::two_factor_wrong_codes::{TwoFactorWrongCodes, WrongCodeCache};
use ou_auth::{exposes_verification_code_for_e2e, AuthConfig, AuthError, HttpProtocol};
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock};
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::enterprise_features::{help_and_support_is_active, EnterpriseFeatures};
use ou_db_pg::private_user_invitations::PrivateUserInvitations;
use ou_db_pg::DbError;
use ou_domain_core::saas_analytics::{AttributionRow, SaasAnalytics};
use ou_model_hooks::{ServerEmailStatus, UserSeatLimitChecker};
use ou_notifications::operator_slack::{
    post_operator_slack, user_created_text, OperatorSlackWebhooks, UserCreatedNotice,
};
use ou_security::{
    CacheRateLimitStore, CaptchaVerifier, ClientIpResolver, IdentityRateLimit,
    IdentityRateLimitConfig,
};
use sqlx::PgPool;

use ou_frontend_host::spa::issues_free_custom_domain_certificates;

use crate::database::subscription_plans_from_env;
use crate::enterprise::{self, EnterpriseContext, EnterpriseModule};
use crate::features::{Context, WiringParts};
use crate::keys::encryption_secret;
use crate::licensing::{EnterpriseLicensing, LicensingRelay};

/// What the installation's own setup token is derived for (Node's
/// `DERIVED_SETUP_TOKEN_LABEL`).
pub const SETUP_TOKEN_LABEL: &str = "oneuptime-first-admin-setup-token";

/// How many bytes of the derived key the setup token is (Node's `DERIVED_SETUP_TOKEN_BYTES`).
const SETUP_TOKEN_BYTES: usize = 16;

/// The longest setup token taken from the environment (Node's `SETUP_TOKEN_MAX_LENGTH`).
const SETUP_TOKEN_MAX_LENGTH: usize = 512;

/// The sign-in configuration Node reads from its environment, signing with
/// `signing_key`.
pub fn auth_config(
    config: &AppConfig,
    env: &EnvSource,
    signing_key: &TokenSigningKey,
) -> AuthConfig {
    let protocol = if config.http_protocol == "https" {
        HttpProtocol::Https
    } else {
        HttpProtocol::Http
    };
    let mut auth = AuthConfig::new(config.host.clone(), protocol, encryption_secret(env));
    auth.token_signing_key = signing_key.clone();
    auth.previous_encryption_secret = env.previous_encryption_secret();
    auth.environment = env.clone();
    let mut warnings = Vec::new();
    auth.is_billing_enabled = crate::billing_enabled(env);
    auth.exposes_verification_code_for_e2e = exposes_verification_code_for_e2e(env, &mut warnings);
    let server_address = auth.server_address();
    let callback = |provider: &str| format!("{server_address}/identity/{provider}/callback");
    let credentials = |prefix: &str| {
        env.get_non_empty(&format!("{prefix}_SIGN_IN_CLIENT_ID"))
            .zip(env.get_non_empty(&format!("{prefix}_SIGN_IN_CLIENT_SECRET")))
    };
    auth.google_sign_in =
        credentials("GOOGLE").map(|(client_id, client_secret)| GoogleSignInConfig {
            client_id,
            client_secret,
            redirect_uri: callback("google"),
        });
    auth.microsoft_sign_in =
        credentials("MICROSOFT").map(|(client_id, client_secret)| MicrosoftSignInConfig {
            client_id,
            client_secret,
            redirect_uri: callback("microsoft"),
        });
    auth
}

/// The token the first account's sign-up must carry (Node's
/// `FirstAdminSetupToken.getToken`): `ONEUPTIME_SETUP_TOKEN` when it is set
/// to a value of the server's own, else one derived from the token signing
/// key. A server with billing has none: its sign-ups never make an admin.
pub fn first_account_setup_token(env: &EnvSource, auth: &AuthConfig) -> Option<String> {
    if auth.is_billing_enabled {
        return None;
    }
    Some(setup_token(env, &auth.token_signing_key))
}

/// `ONEUPTIME_SETUP_TOKEN` without the whitespace around it, when it is set
/// to a value of the server's own (Node's `FirstAdminSetupToken.getConfiguredToken`):
/// none when it is unset, blank, a value the repository ships, or longer than
/// any sign-up could send.
pub fn configured_setup_token(env: &EnvSource) -> Option<String> {
    env.get("ONEUPTIME_SETUP_TOKEN")
        .filter(|value| !ou_config::setup::is_shipped_secret_value(Some(value)))
        .map(|value| value.trim().to_string())
        .filter(|token| !token.is_empty() && token.encode_utf16().count() <= SETUP_TOKEN_MAX_LENGTH)
}

/// The server's setup token, as a server signing with `signing_key` takes it
/// (Node's `FirstAdminSetupToken.getToken`): the configured one, or the one
/// derived from the key.
pub fn setup_token(env: &EnvSource, signing_key: &TokenSigningKey) -> String {
    configured_setup_token(env).unwrap_or_else(|| {
        let key = signing_key.derive_key(SETUP_TOKEN_LABEL);
        key.iter()
            .take(SETUP_TOKEN_BYTES)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    })
}

/// The setup token a process knows from its environment alone, without the
/// installation's key in the database (Node's `FirstAdminSetupToken.isKnown`
/// in a migrate job): ONEUPTIME_SETUP_TOKEN, or the one derived from
/// ENCRYPTION_SECRET when it is the operator's own. None when the server
/// signs with the installation's own key instead.
pub fn setup_token_from_env(env: &EnvSource) -> Option<String> {
    if let Some(token) = configured_setup_token(env) {
        return Some(token);
    }
    let key = TokenSigningKey::from_encryption_secret(Some(&encryption_secret(env)));
    key.is_encryption_secret_used()
        .then(|| setup_token(env, &key))
}

/// The identity routers on `context`'s PostgreSQL and `valkey`, signing with
/// `context.signing_key`, delivering account emails through `mailer`, and
/// holding sign-ins to the Enterprise module's session lengths where present.
/// `context.auth` is told of the sessions they end and builds the permissions
/// of whoever signs in, for every server.
pub fn router<C>(
    context: &Context<'_>,
    cache: Arc<C>,
    mailer: Arc<dyn AccountMailer>,
) -> Result<Router, String>
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    state(context, cache, mailer).map(build_identity_router)
}

/// The state the identity routers run on (see [`router`]), which the Enterprise module's
/// sign-ins share.
pub fn state<C>(
    context: &Context<'_>,
    cache: Arc<C>,
    mailer: Arc<dyn AccountMailer>,
) -> Result<Arc<IdentityAppState>, String>
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    let env = context.env;
    let auth = auth_config(context.config, env, context.signing_key);
    let resolver = Arc::clone(context.auth);
    let enterprise_ctx = EnterpriseContext::of(context);
    let session_lengths = enterprise::session_lengths(context.edition.module(), &enterprise_ctx);
    let licensing = enterprise::licensing(context.edition.module(), &enterprise_ctx);
    let mut store = identity_store(WiringParts::of(context), &auth);
    // Who records sign-ins and failed ones: the Enterprise Edition's audit log, where there is
    // one. Failed attempts are counted in the cache every server shares (issue #6788).
    let mut failed_sign_ins = None;
    if let Some(recorder) =
        enterprise::audit_log_recorder(context.edition.module(), context.datastores)
    {
        let counted = Arc::clone(&cache) as Arc<dyn FailedSignInCache>;
        failed_sign_ins = Some(FailedSignIns::new(Arc::clone(&recorder), counted));
        store = store.with_audit_log(recorder);
    }
    let attempt_limits = AttemptLimits::new(
        Arc::new(IdentityRateLimit::new(
            Arc::new(CacheRateLimitStore::new(Arc::clone(&cache))),
            IdentityRateLimitConfig::from_env(env),
        )),
        ClientIpResolver::from_env(env),
    );
    let message_limits = message_limits(env, &cache);
    let wrong_codes = TwoFactorWrongCodes::new(Arc::clone(&cache) as Arc<dyn WrongCodeCache>);
    let mut state = IdentityAppState::new(
        auth,
        Arc::new(store),
        Arc::new(CacheChallengeStore::new(cache)),
        Arc::new(SsrfGuardedOidcHttpFetcher::from_env(env)),
    )
    .map_err(|error| error.to_string())?
    .with_mailer(mailer)
    .with_attempt_limits(attempt_limits)
    .with_message_limits(message_limits)
    .with_wrong_codes(wrong_codes)
    .with_captcha(CaptchaVerifier::from_env(env))
    .with_permission_refresher(resolver);
    if let Some(source) = session_lengths {
        state = state.with_session_lengths(source);
    }
    if let Some(failed_sign_ins) = failed_sign_ins {
        state = state.with_failed_sign_ins(failed_sign_ins);
    }
    if let Some(licensing) = licensing {
        state = state.with_seat_limit_checker(Arc::new(EnterpriseSeatLimitAdapter(licensing)));
    }
    if let Some(module) = context.edition.module() {
        state =
            state.with_sso_invite_message_source(Arc::new(EnterpriseSsoInviteMessageSource::new(
                Arc::clone(module),
                context.database.enterprise_features(),
            )));
    }
    let operator_slack = OperatorSlackWebhooks::from_lookup(|name| env.get_non_empty(name));
    if operator_slack.on_created_user.is_some() {
        state = state.with_user_created_observer(Arc::new(OperatorSlackUserObserver {
            webhooks: operator_slack,
        }));
    }
    Ok(Arc::new(state))
}

/// The invitations a new private user of a status page, a dashboard or a form is sent, counted
/// where the routes that send a private user's links count them. Every role sends them: a
/// workflow a worker runs makes private users too.
pub(crate) fn private_user_invitations(parts: WiringParts<'_>) -> Arc<dyn PrivateUserInvitations> {
    let auth = auth_config(parts.config, parts.env, parts.signing_key);
    let cache = parts.datastores.app_cache();
    Arc::new(IdentityPrivateUserInvitations::new(
        Arc::new(identity_store(parts, &auth)),
        Arc::new(CacheChallengeStore::new(Arc::clone(&cache))),
        crate::mail::account_mailer(
            parts.config,
            parts.env,
            parts.database,
            Some(parts.datastores.cache_backend()),
        ),
        Arc::new(message_limits(parts.env, &cache)),
    ))
}

/// The accounts on `parts`' PostgreSQL, without who records their sign-ins.
fn identity_store(parts: WiringParts<'_>, auth: &AuthConfig) -> PgIdentityStore {
    PgIdentityStore::new(parts.datastores.postgres.clone(), auth)
        .with_first_account_setup_token(first_account_setup_token(parts.env, auth))
        .with_free_custom_domain_certificates(issues_free_custom_domain_certificates(parts.env))
        .with_subscription_plans(subscription_plans_from_env(parts.env, parts.env_names))
        .with_access_changes(parts.auth.clone())
        .with_account_created_observer(Arc::new(SaasAccountCreatedObserver {
            pool: parts.datastores.postgres.clone(),
            analytics: parts.database.saas_analytics(),
        }))
        .with_milestones(parts.database.milestones())
}

/// How many emails an address a caller names is sent, counted in `cache`.
fn message_limits<C>(env: &EnvSource, cache: &Arc<C>) -> MessageLimits
where
    C: CacheBackend + DistributedLock + 'static,
{
    MessageLimits::new(
        Arc::new(CacheRateLimitStore::new(Arc::clone(cache))),
        MessageLimitConfig::from_env(env),
        ClientIpResolver::from_env(env),
    )
}

/// Bridges [`OperatorSlackWebhooks`] into `ou-auth`'s [`UserCreatedObserver`] so
/// `NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER` hears of every sign-up and SSO account (#14691).
#[derive(Debug, Clone)]
struct OperatorSlackUserObserver {
    webhooks: OperatorSlackWebhooks,
}

#[async_trait]
impl UserCreatedObserver for OperatorSlackUserObserver {
    async fn on_user_created(&self, event: CreatedUserEvent) {
        let Some(webhook_url) = self.webhooks.on_created_user.as_deref() else {
            return;
        };
        let (utm_source, utm_medium, utm_campaign, gad_source, gad_campaign_id, click_ids) =
            match event.attribution {
                Some(attr) => (
                    attr.utm.utm_source,
                    attr.utm.utm_medium,
                    attr.utm.utm_campaign,
                    attr.utm.gad_source,
                    attr.utm.gad_campaign_id,
                    attr.click_ids,
                ),
                None => (None, None, None, None, None, None),
            };
        let text = user_created_text(&UserCreatedNotice {
            email: Some(event.email),
            name: (!event.name.is_empty()).then_some(event.name),
            company_phone_number: event.company_phone_number,
            company_name: event.company_name,
            utm_source,
            utm_medium,
            utm_campaign,
            gad_source,
            gad_campaign_id,
            click_ids,
        });
        let client = self.webhooks.client();
        post_operator_slack(
            &client,
            webhook_url,
            &text,
            "user creation",
            None,
            Some(&event.user_id),
        )
        .await;
    }
}

/// Bridges [`EnterpriseLicensing`] into `ou-auth`'s [`SeatLimitChecker`] so
/// Enterprise seat caps are enforced on new account sign-ups (`#13938`).
#[derive(Debug, Clone)]
pub struct EnterpriseSeatLimitAdapter(pub Arc<dyn EnterpriseLicensing>);

/// Forwards committed sign-ups to [`SaasAnalytics::on_user_created`] (`#15568`).
struct SaasAccountCreatedObserver {
    pool: PgPool,
    analytics: Arc<SaasAnalytics>,
}

impl AccountCreatedObserver for SaasAccountCreatedObserver {
    fn on_account_created(
        &self,
        user: &UserRecord,
        has_password: bool,
        attribution: Option<&SignUpAttribution>,
    ) {
        let row = attribution
            .map(AttributionRow::from_sign_up_attribution)
            .unwrap_or_default();
        self.analytics.on_user_created(
            Some(&self.pool),
            &user.id,
            &user.email,
            has_password,
            Utc::now(),
            &row,
        );
    }
}

fn map_seat_limit_error(err: DbError) -> AuthError {
    match err {
        DbError::BadData(msg) => AuthError::BadData(msg),
        DbError::NotAuthorized(msg) => AuthError::NotAuthorized(msg),
        other => AuthError::ServiceUnavailable(other.to_string()),
    }
}

#[async_trait]
impl SeatLimitChecker for EnterpriseSeatLimitAdapter {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        self.0
            .assert_seat_available_for_new_user()
            .await
            .map_err(map_seat_limit_error)
    }
}

#[async_trait]
impl UserSeatLimitChecker for EnterpriseSeatLimitAdapter {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        self.0.assert_seat_available_for_new_user().await
    }
}

/// Bridges the late-bound [`LicensingRelay`] into both `ou-model-hooks`'s [`UserSeatLimitChecker`]
/// and `ou-auth`'s [`SeatLimitChecker`] (`#16133`).
///
/// On Community Edition (or before an Enterprise licensing provider is installed), the relay is
/// empty and seat checks are a no-op; once `AppDatabase::set_licensing` fills the relay during
/// Enterprise boot, every `User` creation through `PgService` and `CoreDomainState` checks seat
/// availability against the live license.
#[derive(Debug, Clone)]
pub struct LicensingRelaySeatLimitChecker(pub LicensingRelay);

#[async_trait]
impl UserSeatLimitChecker for LicensingRelaySeatLimitChecker {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        let Some(licensing) = self.0.get() else {
            return Ok(());
        };
        licensing.assert_seat_available_for_new_user().await
    }
}

#[async_trait]
impl SeatLimitChecker for LicensingRelaySeatLimitChecker {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        let Some(licensing) = self.0.get() else {
            return Ok(());
        };
        licensing
            .assert_seat_available_for_new_user()
            .await
            .map_err(map_seat_limit_error)
    }
}

/// Whether the server can send email, as the sign-in pages read it from the server's settings and
/// its environment: what a person's own change of address is asked to wait for
/// ([`ou_model_hooks::ModelHookDeps::server_email`]).
#[derive(Debug)]
pub(crate) struct SignInEmailStatus(PgIdentityStore);

impl SignInEmailStatus {
    /// The status of the server set up by `env`, on `postgres`.
    pub(crate) fn new(env: &EnvSource, postgres: PgPool) -> Self {
        // Nothing the question is answered from says where the server is.
        let mut auth = AuthConfig::new("localhost", HttpProtocol::Http, encryption_secret(env));
        auth.previous_encryption_secret = env.previous_encryption_secret();
        auth.environment = env.clone();
        Self(PgIdentityStore::new(postgres, &auth))
    }
}

#[async_trait]
impl ServerEmailStatus for SignInEmailStatus {
    async fn can_send_email(&self) -> bool {
        self.0.can_send_email_publicly().await.unwrap_or(false)
    }
}

/// Bridges Enterprise `HelpAndSupport` settings into `ou-auth`'s [`SsoInviteMessageSource`]
/// so Global SAML/OIDC refusal screens display the server's configured custom `inviteMessage`
/// when `HelpAndSupport` is active (`#10865`, `A4-T1-10`).
#[derive(Debug, Clone)]
pub struct EnterpriseSsoInviteMessageSource {
    module: Arc<dyn EnterpriseModule>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
}

impl EnterpriseSsoInviteMessageSource {
    /// Creates a new custom SSO invite message source backed by `module` and `enterprise_features`.
    pub fn new(
        module: Arc<dyn EnterpriseModule>,
        enterprise_features: Arc<dyn EnterpriseFeatures>,
    ) -> Self {
        Self {
            module,
            enterprise_features,
        }
    }
}

#[async_trait]
impl SsoInviteMessageSource for EnterpriseSsoInviteMessageSource {
    async fn custom_invite_message(&self) -> Option<String> {
        if !help_and_support_is_active(self.enterprise_features.as_ref()) {
            return None;
        }
        let settings = match self.module.help_and_support_settings().await {
            Ok(Some(settings)) => settings,
            Ok(None) => return None,
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "Enterprise help_and_support_settings unavailable for SSO invite refusal screen"
                );
                return None;
            }
        };
        let entry = settings.get("inviteMessage")?.as_object()?;
        if entry.get("choice").and_then(serde_json::Value::as_str) != Some("text") {
            return None;
        }
        entry
            .get("value")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enterprise::EnterpriseError;
    use ou_auth::attribution::{SignUpAttribution, UtmAttribution};
    use ou_config::EnvSource;
    use ou_db_pg::enterprise_features::CommunityEditionFeatures;
    use serde_json::{json, Value};
    use sqlx::postgres::PgPoolOptions;
    use std::time::Duration;
    use uuid::Uuid;

    #[derive(Debug)]
    struct StubHelpModule(Result<Option<Value>, String>);

    #[async_trait]
    impl EnterpriseModule for StubHelpModule {
        fn name(&self) -> &str {
            "stub-enterprise"
        }

        fn version(&self) -> &str {
            "0.0.0"
        }

        async fn help_and_support_settings(&self) -> Result<Option<Value>, EnterpriseError> {
            self.0.clone().map_err(EnterpriseError)
        }
    }

    #[derive(Debug)]
    struct AllFeaturesActive;

    impl EnterpriseFeatures for AllFeaturesActive {
        fn is_feature_active(&self, _feature_id: &str) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn enterprise_sso_invite_message_source_respects_feature_gate_and_choice() {
        let active: Arc<dyn EnterpriseFeatures> = Arc::new(AllFeaturesActive);
        let ce: Arc<dyn EnterpriseFeatures> = Arc::new(CommunityEditionFeatures);

        let text_module: Arc<dyn EnterpriseModule> = Arc::new(StubHelpModule(Ok(Some(json!({
            "inviteMessage": { "choice": "text", "value": "Ask IT at help@acme.test" }
        })))));
        let src_active =
            EnterpriseSsoInviteMessageSource::new(Arc::clone(&text_module), Arc::clone(&active));
        assert_eq!(
            src_active.custom_invite_message().await.as_deref(),
            Some("Ask IT at help@acme.test")
        );

        let src_ce = EnterpriseSsoInviteMessageSource::new(text_module, ce);
        assert_eq!(src_ce.custom_invite_message().await, None);

        let default_module: Arc<dyn EnterpriseModule> = Arc::new(StubHelpModule(Ok(Some(json!({
            "inviteMessage": { "choice": "default" }
        })))));
        let src_default =
            EnterpriseSsoInviteMessageSource::new(default_module, Arc::clone(&active));
        assert_eq!(src_default.custom_invite_message().await, None);

        let err_module: Arc<dyn EnterpriseModule> =
            Arc::new(StubHelpModule(Err("db offline".into())));
        let src_err = EnterpriseSsoInviteMessageSource::new(err_module, active);
        assert_eq!(src_err.custom_invite_message().await, None);
    }

    #[tokio::test]
    async fn identity_observers_and_seat_limit_error_mapping_cover_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(matches!(
            map_seat_limit_error(DbError::BadData("b".into())),
            AuthError::BadData(_)
        ));
        assert!(matches!(
            map_seat_limit_error(DbError::NotAuthorized("a".into())),
            AuthError::NotAuthorized(_)
        ));
        assert!(matches!(
            map_seat_limit_error(DbError::Database("d".into())),
            AuthError::ServiceUnavailable(_)
        ));

        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let saas_obs = SaasAccountCreatedObserver {
            pool,
            analytics: Arc::new(SaasAnalytics::from_env(&EnvSource::default(), false)),
        };
        let user = UserRecord {
            id: Uuid::new_v4().to_string(),
            email: "alice@example.com".into(),
            name: "Alice".into(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        };
        let attr = SignUpAttribution {
            utm: UtmAttribution {
                utm_source: Some("google".into()),
                utm_medium: Some("cpc".into()),
                utm_campaign: Some("launch".into()),
                ..UtmAttribution::default()
            },
            click_ids: None,
            first_touch: None,
        };
        saas_obs.on_account_created(&user, true, None);
        saas_obs.on_account_created(&user, false, Some(&attr));

        // OperatorSlackUserObserver: None webhook returns early; live loopback webhook receives POST
        let no_webhook = OperatorSlackUserObserver {
            webhooks: OperatorSlackWebhooks::from_lookup(|_| None),
        };
        no_webhook
            .on_user_created(CreatedUserEvent {
                user_id: user.id.clone(),
                email: user.email.clone(),
                name: user.name.clone(),
                company_phone_number: None,
                company_name: None,
                attribution: None,
            })
            .await;

        let slack_url = "https://127.0.0.1:1/slack".to_string();
        let obs = OperatorSlackUserObserver {
            webhooks: OperatorSlackWebhooks::from_lookup(|name| {
                (name == "NOTIFICATION_SLACK_WEBHOOK_ON_CREATED_USER").then(|| slack_url.clone())
            }),
        };
        obs.on_user_created(CreatedUserEvent {
            user_id: user.id,
            email: user.email,
            name: user.name,
            company_phone_number: Some("+15551234567".into()),
            company_name: Some("Acme".into()),
            attribution: Some(attr),
        })
        .await;
        Ok(())
    }
}
