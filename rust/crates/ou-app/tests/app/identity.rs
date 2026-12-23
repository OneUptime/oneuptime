//! The identity feature set's configuration, as Node reads it.

use std::sync::Arc;

use async_trait::async_trait;
use ou_app::identity::{
    auth_config, first_account_setup_token, setup_token, setup_token_from_env,
    EnterpriseSeatLimitAdapter, SETUP_TOKEN_LABEL,
};
use ou_app::licensing::{EnterpriseLicenseSnapshot, EnterpriseLicensing, SeatUsage};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::server_sending::SeatLimitChecker;
use ou_auth::{AuthError, HttpProtocol};
use ou_config::EnvSource;
use ou_db_pg::DbError;

use crate::support::{config, TestResult};

fn operator_key() -> TokenSigningKey {
    TokenSigningKey::from_encryption_secret(Some(concat!("an-operator-", "chosen-secret")))
}

#[test]
fn sign_in_is_configured_from_node_s_environment() -> TestResult {
    let previous = concat!("previous-", "secret");
    let env = EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
        ("ENCRYPTION_SECRET_PREVIOUS", previous),
        ("BILLING_ENABLED", "true"),
        ("EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E", "true"),
        ("GOOGLE_SIGN_IN_CLIENT_ID", "google-id"),
        ("GOOGLE_SIGN_IN_CLIENT_SECRET", "google-value"),
        ("MICROSOFT_SIGN_IN_CLIENT_ID", "microsoft-id"),
        ("MICROSOFT_SIGN_IN_CLIENT_SECRET", "microsoft-value"),
    ]);
    let key = operator_key();
    let auth = auth_config(&config(&env)?, &env, &key);
    // How the server sends email and where requests come from are read from it when needed.
    assert_eq!(auth.environment, env);
    assert_eq!(auth.protocol, HttpProtocol::Https);
    assert_eq!(auth.encryption_secret, "secret");
    assert_eq!(auth.previous_encryption_secret.as_deref(), Some(previous));
    assert!(auth.is_billing_enabled);
    assert!(auth.exposes_verification_code_for_e2e);
    assert_eq!(auth.token_signing_key.active_key(), key.active_key());
    let google = auth.google_sign_in.ok_or("Google sign-in is configured")?;
    assert_eq!(
        google.redirect_uri,
        "https://oneuptime.example.com/identity/google/callback"
    );
    let microsoft = auth
        .microsoft_sign_in
        .ok_or("Microsoft sign-in is configured")?;
    assert_eq!(
        microsoft.redirect_uri,
        "https://oneuptime.example.com/identity/microsoft/callback"
    );

    let plain = EnvSource::from_pairs([("HOST", "localhost"), ("GOOGLE_SIGN_IN_CLIENT_ID", "id")]);
    let auth = auth_config(&config(&plain)?, &plain, &key);
    assert_eq!(auth.protocol, HttpProtocol::Http);
    assert!(!auth.exposes_verification_code_for_e2e);
    assert!(auth.google_sign_in.is_none());
    assert!(auth.microsoft_sign_in.is_none());
    Ok(())
}

#[test]
fn the_first_account_s_setup_token_is_node_s() -> TestResult {
    let key = operator_key();
    let derived: String = key
        .derive_key(SETUP_TOKEN_LABEL)
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let token = |pairs: &[(&str, &str)]| -> TestResult<Option<String>> {
        let env = EnvSource::from_pairs(pairs.iter().copied());
        Ok(first_account_setup_token(
            &env,
            &auth_config(&config(&env)?, &env, &key),
        ))
    };
    assert_eq!(token(&[("BILLING_ENABLED", "true")])?, None);
    assert_eq!(
        token(&[("ONEUPTIME_SETUP_TOKEN", "  own-token  ")])?,
        Some("own-token".into())
    );
    assert_eq!(token(&[])?, Some(derived.clone()));
    assert_eq!(
        token(&[(
            "ONEUPTIME_SETUP_TOKEN",
            "please-change-this-to-random-value"
        )])?,
        Some(derived.clone())
    );
    let long = "x".repeat(513);
    assert_eq!(
        token(&[("ONEUPTIME_SETUP_TOKEN", long.as_str())])?,
        Some(derived)
    );
    Ok(())
}

#[test]
fn a_process_knows_the_setup_token_from_its_environment_by_a_usable_token_or_its_own_key() {
    let known = |pairs: &[(&str, &str)]| {
        setup_token_from_env(&EnvSource::from_pairs(pairs.iter().copied()))
    };
    assert_eq!(
        known(&[("ONEUPTIME_SETUP_TOKEN", " a-token ")]).as_deref(),
        Some("a-token")
    );
    assert_eq!(
        known(&[("ONEUPTIME_SETUP_TOKEN", "please-change-this")]),
        None
    );
    assert_eq!(
        known(&[("ONEUPTIME_SETUP_TOKEN", "t".repeat(513).as_str())]),
        None
    );
    // The token derived from ENCRYPTION_SECRET, when that is the operator's own.
    for shipped in ["please-change-this-to-random-value", " ", "secret"] {
        assert_eq!(
            known(&[("ENCRYPTION_SECRET", shipped)]),
            None,
            "{shipped:?}"
        );
    }
    assert_eq!(known(&[]), None);
    let own = concat!("an-operator-", "chosen-secret");
    let env = EnvSource::from_pairs([("ENCRYPTION_SECRET", own)]);
    assert_eq!(
        known(&[("ENCRYPTION_SECRET", own)]),
        Some(setup_token(&env, &operator_key()))
    );
}

#[test]
fn server_email_environment_reads_global_email_variables() {
    let env = EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SERVER_TYPE", "sendgrid"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@example.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
        ("GLOBAL_EMAIL_SENDGRID_API_KEY", concat!("SG.test-", "key")),
    ]);
    let reading = ou_app::mail::server_email_environment(&env);
    assert!(reading.is_set);
    assert!(reading.is_usable(), "{reading:?}");

    let invalid = EnvSource::from_pairs([("GLOBAL_EMAIL_SERVER_TYPE", "unknown-provider")]);
    let bad = ou_app::mail::server_email_environment(&invalid);
    assert!(bad.is_set);
    assert!(bad.problem().is_some());
}

#[derive(Debug)]
struct FakeLicensing {
    outcome: fn() -> Result<(), DbError>,
}

#[async_trait]
impl EnterpriseLicensing for FakeLicensing {
    async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
        Err(DbError::BadData("unused".to_string()))
    }

    fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
        None
    }

    async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
        Ok(None)
    }

    async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
        (self.outcome)()
    }
}

#[tokio::test]
async fn enterprise_seat_limit_adapter_maps_licensing_errors() {
    let ok = EnterpriseSeatLimitAdapter(Arc::new(FakeLicensing { outcome: || Ok(()) }));
    assert!(ok.assert_seat_available_for_new_user().await.is_ok());

    let capped = EnterpriseSeatLimitAdapter(Arc::new(FakeLicensing {
        outcome: || Err(DbError::BadData("Seat limit reached.".to_string())),
    }));
    assert!(matches!(
        capped.assert_seat_available_for_new_user().await,
        Err(AuthError::BadData(msg)) if msg == "Seat limit reached."
    ));

    let denied = EnterpriseSeatLimitAdapter(Arc::new(FakeLicensing {
        outcome: || Err(DbError::NotAuthorized("Not licensed.".to_string())),
    }));
    assert!(matches!(
        denied.assert_seat_available_for_new_user().await,
        Err(AuthError::NotAuthorized(msg)) if msg == "Not licensed."
    ));
}
