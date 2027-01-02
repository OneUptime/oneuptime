//! A password a sign-in proves under a hash older than today's is stored again
//! under today's, as Node's `verifyHashedColumnValue` stores it: over only the
//! hash and salt it proved, no longer counted as generated, and a write that
//! fails is logged while the sign-in goes on. So is a private user's, of a
//! status page, a dashboard or a form.

use crate::common::{user, App, TestResult, SECRET};
use axum::http::StatusCode;
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::router::{
    IdentityStore, PrivateResourceConfig, PrivateResourceKind, PrivateUserRecord, UserRecord,
};
use serde_json::{json, Value};
use uuid::Uuid;

const PAGE_PROJECT: &str = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";
const STATUS_PAGE: &str = "7a2c9d3f-1e2b-4c3d-8e9f-0a1b2c3d4e5f";
const DASHBOARD: &str = "8b3d0e4a-2f3c-4d4e-9f0a-1b2c3d4e5f60";
const FORM: &str = "9c4e1f5b-3a4d-4e5f-8a1b-2c3d4e5f6071";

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
    let held = app
        .store
        .upgrade_password_hash(&before.id, "an older hash", stored_salt, &hash, &salt)
        .await?;
    assert_eq!(kept(&app).await?, as_kept);
    let held = held.ok_or("no password")?;
    assert_eq!((held.hash, held.salt), (as_kept.0, as_kept.1));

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

/// `kind`'s `resource_id`, which signs its visitors in with a password, and
/// its private user at Ada's address, whose password a release before scrypt
/// hashed.
async fn private_ada_under_an_old_hash(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<PrivateUserRecord, Box<dyn std::error::Error>> {
    app.store.seed_private_resource(PrivateResourceConfig {
        kind,
        resource_id: resource_id.to_string(),
        project_id: PAGE_PROJECT.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: false,
        public_url: "https://pages.example.com/".to_string(),
        name: "Acme".to_string(),
    });
    let salt = PasswordHash::generate_salt();
    let visitor = PrivateUserRecord {
        id: Uuid::new_v4().to_string(),
        kind,
        resource_id: resource_id.to_string(),
        project_id: PAGE_PROJECT.to_string(),
        email: "ada@example.com".to_string(),
        password_hash: PasswordHash::legacy_hash_v2(&password(), SECRET, &salt),
        password_salt: Some(salt),
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    Ok(app.store.upsert_private_user(visitor).await?)
}

/// Signs Ada in to `kind`'s `resource_id` with her password.
async fn private_sign_in(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut data = json!({ "email": "ada@example.com", "password": password() });
    let route = match kind {
        PrivateResourceKind::StatusPage => {
            data["statusPageId"] = json!(resource_id);
            "/status-page/login".to_string()
        }
        PrivateResourceKind::Dashboard => {
            format!("/api/dashboard/private-user/login/{resource_id}")
        }
        PrivateResourceKind::Form => format!("/api/form/private-user/login/{resource_id}"),
    };
    let (status, _, answer) = app.post(&route, json!({ "data": data })).await?;
    Ok((status, answer))
}

/// What `visitor`'s account holds of their password: its hash and its salt.
async fn private_kept(
    app: &App,
    visitor: &PrivateUserRecord,
) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    let found = app
        .store
        .find_private_user_by_id(visitor.kind, &visitor.id)
        .await?;
    let kept = found.ok_or("the private user")?;
    Ok((kept.password_hash, kept.password_salt))
}

/// A private user's sign-in to a status page, a dashboard or a form stores
/// the password it proved under an old hash again, under today's.
async fn a_private_users_password_proved_under_an_old_hash_is_stored_again() -> TestResult {
    let app = App::new()?;
    let resources = [
        (PrivateResourceKind::StatusPage, STATUS_PAGE),
        (PrivateResourceKind::Dashboard, DASHBOARD),
        (PrivateResourceKind::Form, FORM),
    ];
    for (kind, resource_id) in resources {
        let before = private_ada_under_an_old_hash(&app, kind, resource_id).await?;
        let (status, answer) = private_sign_in(&app, kind, resource_id).await?;
        assert_eq!(status, StatusCode::OK, "{kind:?}: {answer}");
        let (hash, salt) = private_kept(&app, &before).await?;
        let salt = salt.ok_or("a salt")?;
        assert_ne!(Some(&salt), before.password_salt.as_ref(), "{kind:?}");
        assert_eq!(hash, PasswordHash::hash(&password(), &salt, SECRET)?);
    }
    Ok(())
}

/// Two sign-ins at once, from a phone and a computer, both prove the password under the old hash.
/// The one that is second to store it again goes on with what the first has stored.
async fn two_sign_ins_at_once_under_an_old_hash_both_go_on() -> TestResult {
    let app = App::new()?;
    let ada = ada_under_an_old_hash(&app).await?;
    let (one, other) = tokio::join!(
        app.post("/api/identity/login", credentials()),
        app.post("/api/identity/login", credentials()),
    );
    for (status, _, answer) in [one?, other?] {
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 2);

    let kind = PrivateResourceKind::StatusPage;
    private_ada_under_an_old_hash(&app, kind, STATUS_PAGE).await?;
    let (one, other) = tokio::join!(
        private_sign_in(&app, kind, STATUS_PAGE),
        private_sign_in(&app, kind, STATUS_PAGE),
    );
    for (status, answer) in [one?, other?] {
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    Ok(())
}

/// A private user's password that cannot be stored again still signs them
/// in, as Node's does, and the old hash is kept.
async fn a_private_users_password_that_cannot_be_stored_again_still_signs_in() -> TestResult {
    let app = App::new()?;
    let kind = PrivateResourceKind::StatusPage;
    let before = private_ada_under_an_old_hash(&app, kind, STATUS_PAGE).await?;
    app.store.simulate_account_store_outage(true);
    let (status, answer) = private_sign_in(&app, kind, STATUS_PAGE).await?;
    app.store.simulate_account_store_outage(false);
    assert_eq!(status, StatusCode::OK, "{answer}");
    let as_kept = (before.password_hash.clone(), before.password_salt.clone());
    assert_eq!(private_kept(&app, &before).await?, as_kept);
    Ok(())
}

ou_auth::twin_tests!(
    a_password_proved_under_an_old_hash_is_stored_again,
    a_password_that_cannot_be_stored_again_still_signs_in,
    a_private_users_password_proved_under_an_old_hash_is_stored_again,
    two_sign_ins_at_once_under_an_old_hash_both_go_on,
    a_private_users_password_that_cannot_be_stored_again_still_signs_in,
);
