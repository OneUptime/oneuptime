//! The Identity feature set (`packages/App/FeatureSet/Identity`): sign-up,
//! sign-in, sessions, passkeys, SSO and the status page's, dashboards' and
//! forms' private users, on Node's own PostgreSQL tables through ou-auth's
//! `PgIdentityStore`.
//!
//! What has to be the same on every replica is kept in Valkey, as Node keeps
//! it in Redis: the passkey challenges, the credential routes' attempt
//! counts and the counts of the emails sent to an address a caller names.
//! A server without Valkey does not mount it.

use std::sync::Arc;

use axum::Router;
use ou_auth::account_mail::AccountMailer;
use ou_auth::attempt_limits::AttemptLimits;
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_auth::oidc::{GoogleSignInConfig, MicrosoftSignInConfig, SsrfGuardedOidcHttpFetcher};
use ou_auth::passkeys::CacheChallengeStore;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::{build_identity_router, IdentityAppState};
use ou_auth::session_length::SessionLengthSource;
use ou_auth::{exposes_verification_code_for_e2e, AuthConfig, HttpProtocol};
use ou_base_api::PgAuthResolver;
use ou_cache::ValkeyCacheBackend;
use ou_config::{AppConfig, EnvSource};
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, IdentityRateLimit, IdentityRateLimitConfig,
};
use sqlx::PgPool;

use ou_frontend_host::spa::issues_free_custom_domain_certificates;

use crate::keys::encryption_secret;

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
    auth.previous_encryption_secret = env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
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
    let configured = env
        .get("ONEUPTIME_SETUP_TOKEN")
        .filter(|value| !ou_config::setup::is_shipped_secret_value(Some(value)))
        .map(|value| value.trim().to_string())
        .filter(|token| {
            !token.is_empty() && token.encode_utf16().count() <= SETUP_TOKEN_MAX_LENGTH
        });
    Some(configured.unwrap_or_else(|| {
        let key = auth.token_signing_key.derive_key(SETUP_TOKEN_LABEL);
        key.iter()
            .take(SETUP_TOKEN_BYTES)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }))
}

/// The identity routers, on `postgres` and `valkey`, signing with
/// `signing_key`, delivering account emails through `mailer`, and holding
/// sign-ins to `session_lengths` (the Enterprise module's, where it holds
/// some). `resolver` is told of the sessions they end and builds the
/// permissions of whoever signs in, for every server.
pub fn router(
    config: &AppConfig,
    env: &EnvSource,
    signing_key: &TokenSigningKey,
    postgres: PgPool,
    valkey: Arc<ValkeyCacheBackend>,
    session_lengths: Option<Arc<dyn SessionLengthSource>>,
    resolver: Arc<PgAuthResolver>,
    mailer: Arc<dyn AccountMailer>,
) -> Result<Router, String> {
    let auth = auth_config(config, env, signing_key);
    let store = PgIdentityStore::new(postgres, &auth)
        .with_first_account_setup_token(first_account_setup_token(env, &auth))
        .with_free_custom_domain_certificates(issues_free_custom_domain_certificates(env))
        .with_access_changes(resolver.clone());
    let attempt_limits = AttemptLimits::new(
        Arc::new(IdentityRateLimit::new(
            Arc::new(CacheRateLimitStore::new(Arc::clone(&valkey))),
            IdentityRateLimitConfig::from_env(env),
        )),
        ClientIpResolver::from_env(env),
    );
    let message_limits = MessageLimits::new(
        Arc::new(CacheRateLimitStore::new(Arc::clone(&valkey))),
        MessageLimitConfig::from_env(env),
        ClientIpResolver::from_env(env),
    );
    let mut state = IdentityAppState::new(
        auth,
        Arc::new(store),
        Arc::new(CacheChallengeStore::new(valkey)),
        Arc::new(SsrfGuardedOidcHttpFetcher::default()),
    )
    .map_err(|error| error.to_string())?
    .with_mailer(mailer)
    .with_attempt_limits(attempt_limits)
    .with_message_limits(message_limits)
    .with_permission_refresher(resolver);
    if let Some(source) = session_lengths {
        state = state.with_session_lengths(source);
    }
    Ok(build_identity_router(Arc::new(state)))
}
