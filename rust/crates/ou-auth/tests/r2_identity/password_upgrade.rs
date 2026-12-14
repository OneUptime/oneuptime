//! A password a sign-in proves under a hash older than today's is stored again
//! under today's, as Node's `verifyHashedColumnValue` stores it: over only the
//! hash and salt it proved, no longer counted as generated, and a write that
//! fails is logged while the sign-in goes on.

use crate::common::{user, App, TestResult, SECRET};
use axum::http::StatusCode;
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::router::{IdentityStore, UserRecord};
use serde_json::{json, Value};

fn password() -> String {
    ["Stored", "Again", "Password", "7"].join("-")
}

fn credentials() -> Value {
    json!({ "data": { "email": "ada@example.com", "password": password() } })
}

/// Ada, whose password OneUptime generated and a release before scrypt
/// hashed (`SHA256("v2:" + salt + ":" + secret + ":" + password)`).
async fn ada_under_an_old_hash(app: &App) -> Result<UserRecord, Box<dyn std::error::Error>> {
    let mut ada = user("ada@example.com", &password())?;
    let salt = ada.password_salt.clone().unwrap_or_default();
    ada.password_hash = PasswordHash::legacy_hash_v2(&password(), SECRET, &salt);
    ada.is_password_generated = true;
    Ok(app.store.upsert_user(ada).await?)
}

/// What Ada's account holds of her password: its hash, its salt, and whether
/// OneUptime generated it.
async fn kept(app: &App) -> Result<(String, Option<String>, bool), Box<dyn std::error::Error>> {
    let found = app.store.find_user_by_email("ada@example.com").await?;
    let ada = found.ok_or("Ada's account")?;
    Ok((
        ada.password_hash,
        ada.password_salt,
        ada.is_password_generated,
    ))
}

/// A sign-in stores the password it proved under an old hash again, under
/// today's, and no longer counts it as generated; a write over a hash the
/// account does not hold changes nothing.
async fn a_password_proved_under_an_old_hash_is_stored_again() -> TestResult {
    let app = App::new()?;
    let before = ada_under_an_old_hash(&app).await?;
    let as_kept = (
        before.password_hash.clone(),
        before.password_salt.clone(),
        true,
    );
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(&password(), &salt, SECRET)?;
    let stored_salt = before.password_salt.as_deref();
    app.store
        .upgrade_password_hash(&before.id, "an older hash", stored_salt, &hash, &salt)
        .await?;
    assert_eq!(kept(&app).await?, as_kept);

    let (status, _, answer) = app.post("/api/identity/login", credentials()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (hash, salt, is_generated) = kept(&app).await?;
    let salt = salt.ok_or("a salt")?;
    assert_ne!(Some(&salt), before.password_salt.as_ref());
    assert_eq!(hash, PasswordHash::hash(&password(), &salt, SECRET)?);
    assert!(!PasswordHash::needs_upgrade(&hash));
    assert!(!is_generated);

    let (status, _, answer) = app.post("/api/identity/login", credentials()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(kept(&app).await?, (hash, Some(salt), false));
    Ok(())
}

/// A password that cannot be stored again still signs its account in, as
/// Node's does: the write's failure is logged, and the old hash kept.
async fn a_password_that_cannot_be_stored_again_still_signs_in() -> TestResult {
    let app = App::new()?;
    let before = ada_under_an_old_hash(&app).await?;
    app.store.simulate_account_store_outage(true);
    let (status, _, answer) = app.post("/api/identity/login", credentials()).await?;
    app.store.simulate_account_store_outage(false);
    assert_eq!(status, StatusCode::OK, "{answer}");
    let as_kept = (before.password_hash, before.password_salt, true);
    assert_eq!(kept(&app).await?, as_kept);
    Ok(())
}

ou_auth::twin_tests!(
    a_password_proved_under_an_old_hash_is_stored_again,
    a_password_that_cannot_be_stored_again_still_signs_in,
);
