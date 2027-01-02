//! What a log line, a panic message or a failed assertion carries of an account,
//! a session, a provider's settings or a sign-in is safe to read: printing one
//! never shows a password, a token, a key or another secret it holds.

use chrono::Utc;
use ou_auth::crypto_tokens::UserSessionCookieInput;
use ou_auth::oidc::{
    GoogleSignInConfig, MicrosoftSignInConfig, MobileSsoExchangeRequest, MobileSsoSignIn,
    OidcAuthParameters, OidcCallbackOutcome, OidcStateCookiePayload, ProviderEmailVerification,
};
use ou_auth::passkeys::MobilePasskeyExchangeRequest;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::router::MarketplaceAccount;
use ou_auth::store::{
    GlobalAuthSettings, InMemoryIdentityStore, InvitationRecord, OidcProviderConfig,
    PrivateResourceKind, PrivateSessionRecord, PrivateUserRecord, ResellerRecord, StoredPassword,
    TotpAuthenticatorRecord, UserRecord, UserSessionRecord,
};
use ou_auth::{AuthConfig, HttpProtocol};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

/// A secret no output should contain.
const SECRET: &str = "never-print-this-secret-9b2e4a";

fn secret() -> String {
    SECRET.to_string()
}

#[test]
fn nothing_secret_is_printed() {
    let now = Utc::now();
    let google = GoogleSignInConfig {
        client_id: "google-client".to_string(),
        client_secret: secret(),
        redirect_uri: "https://oneuptime.example/identity/google/callback".to_string(),
    };
    let microsoft = MicrosoftSignInConfig {
        client_id: "microsoft-client".to_string(),
        client_secret: secret(),
        redirect_uri: "https://oneuptime.example/identity/microsoft/callback".to_string(),
    };
    let mut config = AuthConfig::new("oneuptime.example", HttpProtocol::Https, SECRET);
    config.previous_encryption_secret = Some(secret());
    config.google_sign_in = Some(google.clone());
    config.microsoft_sign_in = Some(microsoft.clone());
    let printed = [
        format!("{config:?}"),
        format!("{google:?}"),
        format!("{microsoft:?}"),
        format!(
            "{:?}",
            GlobalAuthSettings {
                first_account_setup_token: Some(secret()),
                ..GlobalAuthSettings::default()
            }
        ),
        format!(
            "{:?}",
            UserRecord {
                id: "user-1".to_string(),
                email: "person@example.com".to_string(),
                name: "Person".to_string(),
                timezone: None,
                clock_format: None,
                language: None,
                profile_pic_id: None,
                password_hash: secret(),
                password_salt: Some(secret()),
                is_password_generated: false,
                is_email_verified: true,
                is_blocked: false,
                is_master_admin: false,
                enable_two_factor_auth: true,
                reset_password_token: Some(secret()),
                reset_password_expires_at: None,
                magic_link_token: Some(secret()),
                magic_link_expires_at: None,
            }
        ),
        format!(
            "{:?}",
            TotpAuthenticatorRecord {
                id: "authenticator-1".to_string(),
                user_id: "user-1".to_string(),
                name: "Authenticator App".to_string(),
                secret: secret(),
                otp_url: format!("otpauth://totp/OneUptime:person?secret={}", secret()),
                is_verified: true,
            }
        ),
        format!(
            "{:?}",
            UserSessionRecord {
                id: "session-1".to_string(),
                user_id: "user-1".to_string(),
                refresh_token: secret(),
                refresh_token_expires_at: now,
                is_global_login: true,
                is_revoked: false,
                user_agent: None,
                ip_address: None,
                device_name: None,
                device_type: None,
                device_os: None,
                device_browser: None,
                created_at: now,
                last_active_at: now,
                reauthenticated_at: None,
                additional_info: None,
                saml_sign_in: None,
                oidc_sign_in: None,
            }
        ),
        format!(
            "{:?}",
            InvitationRecord {
                token: secret(),
                project_id: "project-1".to_string(),
                team_id: "team-1".to_string(),
                email: "person@example.com".to_string(),
                accepted: false,
            }
        ),
        format!(
            "{:?}",
            OidcProviderConfig {
                id: "provider-1".to_string(),
                owner_id: None,
                name: "Okta".to_string(),
                description: String::new(),
                is_enabled: true,
                discovery_url: "https://idp.example/.well-known/openid-configuration".to_string(),
                issuer_url: "https://idp.example".to_string(),
                authorization_endpoint: "https://idp.example/authorize".to_string(),
                client_id: "client".to_string(),
                client_secret: secret(),
                scopes: "openid email profile".to_string(),
                email_claim: "email".to_string(),
                default_team_ids: Vec::new(),
                disable_sign_up_with_sso: false,
                global_attachments: Vec::new(),
                sign_out_of_identity_provider: false,
            }
        ),
        format!(
            "{:?}",
            ResellerRecord {
                id: "reseller-1".to_string(),
                username: "partner".to_string(),
                password: secret(),
            }
        ),
        format!(
            "{:?}",
            PrivateUserRecord {
                id: "private-1".to_string(),
                kind: PrivateResourceKind::StatusPage,
                resource_id: "page-1".to_string(),
                project_id: "page-1".to_string(),
                email: "reader@example.com".to_string(),
                password_hash: secret(),
                password_salt: Some(secret()),
                reset_password_token: Some(secret()),
                reset_password_expires_at: None,
                magic_link_token: Some(secret()),
                magic_link_expires_at: None,
            }
        ),
        format!(
            "{:?}",
            PrivateSessionRecord {
                id: "private-session-1".to_string(),
                kind: PrivateResourceKind::Dashboard,
                resource_id: "dashboard-1".to_string(),
                user_id: "private-1".to_string(),
                refresh_token: secret(),
                created_at: now,
                expires_at: now,
                is_revoked: false,
                sso_binding: None,
            }
        ),
        format!(
            "{:?}",
            OidcStateCookiePayload {
                state: "state-1".to_string(),
                nonce: secret(),
                code_verifier: secret(),
                is_mobile: false,
                mobile_flow_id: None,
                sign_in_again_requested_at: None,
            }
        ),
        format!(
            "{:?}",
            OidcAuthParameters {
                state: "state-1".to_string(),
                nonce: secret(),
                code_verifier: secret(),
                code_challenge: "challenge".to_string(),
            }
        ),
        format!(
            "{:?}",
            OidcCallbackOutcome {
                email: "person@example.com".to_string(),
                email_verification: ProviderEmailVerification::Verified,
                name: None,
                issuer: "https://idp.example".to_string(),
                id_token: secret(),
                claims: serde_json::Map::from_iter([(
                    "at_hash".to_string(),
                    serde_json::Value::String(secret()),
                )]),
                auth_time: None,
                end_session_endpoint: None,
            }
        ),
        format!(
            "{:?}",
            MobileSsoSignIn {
                access_token: secret(),
                refresh_token: secret(),
                refresh_token_expires_at: now.to_rfc3339(),
                user_id: "user-1".to_string(),
                email: "person@example.com".to_string(),
                name: "Person".to_string(),
                is_master_admin: false,
                global_sso_token: Some(secret()),
                sso_token: Some(secret()),
                project_id: None,
            }
        ),
        format!(
            "{:?}",
            MobileSsoExchangeRequest {
                code: secret(),
                code_verifier: secret(),
                state: "state-1".to_string(),
            }
        ),
        format!(
            "{:?}",
            MobilePasskeyExchangeRequest {
                code: secret(),
                code_verifier: secret(),
                state: "state-1".to_string(),
            }
        ),
        format!(
            "{:?}",
            UserSessionCookieInput {
                user_id: "user-1",
                email: "person@example.com",
                name: "Person",
                timezone: None,
                is_master_admin: false,
                profile_pic_id: None,
                access_token: SECRET,
                access_token_ttl_seconds: 900,
                refresh_token: SECRET,
                refresh_token_ttl_seconds: 86_400,
                sign_out_token: SECRET,
                protocol: HttpProtocol::Https,
            }
        ),
    ];
    for line in &printed {
        assert!(!line.contains(SECRET), "{line}");
        assert!(line.ends_with(", .. }"), "{line}");
    }
    let password = StoredPassword {
        hash: secret(),
        salt: Some(secret()),
    };
    assert_eq!(format!("{password:?}"), "StoredPassword { .. }");
    // The account a cloud marketplace's sign-in found prints as the account prints itself.
    let found = format!(
        "{:?}",
        MarketplaceAccount::Found(Box::new(UserRecord {
            id: "user-1".to_string(),
            email: "person@example.com".to_string(),
            name: "Person".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: secret(),
            password_salt: Some(secret()),
            is_password_generated: true,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: Some(secret()),
            reset_password_expires_at: None,
            magic_link_token: Some(secret()),
            magic_link_expires_at: None,
        }))
    );
    assert!(!found.contains(SECRET), "{found}");
    assert!(found.starts_with("Found(UserRecord {"), "{found}");

    // The store keys invitations by their tokens, and holds the secrets above.
    let store = InMemoryIdentityStore::new();
    store.seed_invitation(InvitationRecord {
        token: secret(),
        project_id: "project-1".to_string(),
        team_id: "team-1".to_string(),
        email: "person@example.com".to_string(),
        accepted: false,
    });
    store.seed_reseller("reseller-1", "partner", SECRET);
    assert_eq!(
        format!("{store:?}"),
        "InMemoryIdentityStore { users: 0, sessions: 0, invitations: 1, .. }"
    );
}

/// The store over Node's tables holds the encryption secret and the first
/// sign-up's token, and prints neither, nor its pool.
#[tokio::test]
async fn the_postgres_store_prints_no_secret() {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    let config = AuthConfig::new("oneuptime.example", HttpProtocol::Https, SECRET);
    let store = PgIdentityStore::new(pool, &config).with_first_account_setup_token(Some(secret()));
    assert_eq!(
        format!("{store:?}"),
        r#"PgIdentityStore { host: "oneuptime.example", protocol: Https, .. }"#
    );
}
