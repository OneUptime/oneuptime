//! Codes at the second step of signing in (Node's `TwoFactorWrongCodes` in
//! `login`, and `MasterAdminTwoFactorRequirement`): wrong ones slow the
//! account down, whoever sends them, and its owner is told; one that passes
//! forgets them, and keeps two-factor authentication on. A right one works once.

use crate::common::{user, App, TestResult, SECRET};
use async_trait::async_trait;
use axum::http::{header, HeaderMap, StatusCode};
use chrono::{Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::{AccountSecurityEvent, BackupCodeUse, SignInBegunWith};
use ou_auth::crypto_tokens::{
    generate_backup_codes, generate_totp_code, generate_totp_secret, totp_code_step, totp_otp_url,
};
use ou_auth::router::{GlobalAuthSettings, IdentityStore, TotpAuthenticatorRecord, UserRecord};
use ou_auth::two_factor_wrong_codes::TwoFactorWrongCodes;
use ou_cache::{AtomicCacheBackend, AttemptPace, CacheBackend, CacheError, PacedAttempt};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const ADA: &str = "ada@example.com";
pub const APP_CODE: &str = "/api/identity/verify-totp-auth";
const BACKUP_CODE: &str = "/api/identity/verify-backup-code";
const WRONG_CODE: &str =
    "That code is not right. Enter the 6-digit code your authenticator app shows now.";

fn password() -> String {
    ["Correct", "Horse", "Battery", "1"].join("-")
}

pub fn now() -> Result<u64, std::num::TryFromIntError> {
    u64::try_from(Utc::now().timestamp())
}

/// Adds an authenticator app to the account `user_id`, one that showed its
/// first code when it `is_verified`: its secret.
pub async fn sets_up_an_app(
    app: &App,
    user_id: &str,
    is_verified: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let secret = generate_totp_secret();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            name: "Phone".to_string(),
            otp_url: totp_otp_url(&secret, ADA),
            secret: secret.clone(),
            is_verified,
        })
        .await?;
    Ok(secret)
}

/// Ada, who signs in with an authenticator app: her account, and the app's
/// secret. `change` is made to the account before it is saved.
pub async fn ada_with_an_app(
    app: &App,
    change: impl FnOnce(&mut UserRecord),
) -> Result<(UserRecord, String), Box<dyn std::error::Error>> {
    let mut ada = user(ADA, &password())?;
    ada.enable_two_factor_auth = true;
    change(&mut ada);
    let ada = app.store.upsert_user(ada).await?;
    let secret = sets_up_an_app(app, &ada.id, true).await?;
    Ok((ada, secret))
}

/// A code the app of `secret` does not show around now.
pub fn wrong_code(secret: &str) -> Result<String, Box<dyn std::error::Error>> {
    let now = now()?;
    let wrong = (0..1_000)
        .map(|n| format!("{n:06}"))
        .find(|code| totp_code_step(secret, code, now).is_none());
    Ok(wrong.ok_or("every code is right")?)
}

pub fn with_password(field: &str, code: &str) -> Value {
    json!({ "data": { "email": ADA, "password": password(), field: code } })
}

fn is_signed_in(headers: &HeaderMap, answer: &Value) -> bool {
    headers.contains_key(header::SET_COOKIE) && answer["_miscData"]["accessToken"].is_string()
}

/// What Ada's mailbox was told so far, once the work after the answers is done.
async fn told(app: &App) -> Result<Vec<AccountSecurityEvent>, Box<dyn std::error::Error>> {
    app.outbox().await?;
    let mails = app.mailer.sent_security();
    assert!(mails.iter().all(|mail| mail.to == ADA), "{mails:?}");
    Ok(mails.into_iter().map(|mail| mail.event).collect())
}

async fn wrong_codes_slow_the_account_down_and_its_owner_is_told() -> TestResult {
    let app = App::new()?;
    let german = |ada: &mut UserRecord| ada.language = Some("de".to_string());
    let (ada, secret) = ada_with_an_app(&app, german).await?;
    let codes = generate_backup_codes(&ada.id, SECRET);
    let hashes: Vec<String> = codes.iter().map(|(_, hash)| hash.clone()).collect();
    app.store.add_backup_codes(&ada.id, &hashes).await?;
    let wrong = with_password("code", &wrong_code(&secret)?);

    // The first few cost nothing; her mail goes once the next one waits.
    for nth in 1..=5 {
        let (status, _, answer) = app.post(APP_CODE, wrong.clone()).await?;
        let refused = json!({ "message": WRONG_CODE });
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
        let waits_began = AccountSecurityEvent::WrongTwoFactorCodes {
            in_a_row: 5,
            begun_with: SignInBegunWith::Password,
        };
        let expected = if nth == 5 { vec![waits_began] } else { vec![] };
        assert_eq!(told(&app).await?, expected, "{nth}");
    }

    // While the account waits no code is checked, the right one no more than
    // a wrong one, and she is not told twice.
    let right = with_password("code", &generate_totp_code(&secret, now()?)?);
    for code in [&wrong, &right] {
        let (status, headers, answer) = app.post(APP_CODE, code.clone()).await?;
        let message = "Too many wrong codes have been entered for this account. Please wait 1 minute before you try another code, or use a backup code. If you did not enter these codes, reset your password.";
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(answer, json!({ "message": message }));
        let wait = headers.get(header::RETRY_AFTER).ok_or("no Retry-After")?;
        assert!((1..=60).contains(&wait.to_str()?.parse::<u64>()?));
        assert!(!is_signed_in(&headers, &answer));
    }
    assert_eq!(told(&app).await?.len(), 1);
    assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());

    // A backup code is counted apart, and is still her way in: she is told
    // it was used, and how many are left.
    let (code, _) = codes.first().ok_or("no backup code")?;
    let (status, headers, answer) = app
        .post(BACKUP_CODE, with_password("backupCode", code))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    let remaining = codes.len() - 1;
    let used = AccountSecurityEvent::BackupCodeUsed {
        remaining,
        used_for: BackupCodeUse::SignIn,
    };
    assert_eq!(told(&app).await?.last(), Some(&used));
    // That email is in the language she chose; the one of the wrong codes is in English.
    let mails = app.mailer.sent_security();
    let languages: Vec<Option<&str>> = mails.iter().map(|m| m.language.as_deref()).collect();
    assert_eq!(languages, [None, Some("de")]);

    // A second step that passed forgets the wrong codes of both kinds.
    let (status, headers, answer) = app.post(APP_CODE, right).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");
    Ok(())
}

/// A code of an authenticator app signs in once, however soon it is entered
/// again, and once of two requests at the same moment. The next one does at
/// once.
async fn a_code_of_an_authenticator_app_signs_in_once() -> TestResult {
    let app = App::new()?;
    let (ada, secret) = ada_with_an_app(&app, |_| ()).await?;
    let start = now()?;
    let first = with_password("code", &generate_totp_code(&secret, start)?);
    let next = with_password("code", &generate_totp_code(&secret, start + 30)?);
    let (status, headers, answer) = app.post(APP_CODE, first.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(is_signed_in(&headers, &answer), "{answer}");

    let (status, headers, answer) = app.post(APP_CODE, first).await?;
    let used = "That code was used already. Wait for your authenticator app to show the next one, then enter it.";
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer, json!({ "message": used }));
    assert!(!is_signed_in(&headers, &answer));

    let both = tokio::join!(app.post(APP_CODE, next.clone()), app.post(APP_CODE, next));
    let mut statuses = [both.0?.0, both.1?.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [StatusCode::OK, StatusCode::BAD_REQUEST]);
    assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 2);
    Ok(())
}

async fn wrong_backup_codes_wait_too_and_a_new_password_ends_the_wait() -> TestResult {
    let app = App::new()?;
    let (link, reset) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let soon = Some(Utc::now() + Duration::minutes(15));
    let (_, secret) = ada_with_an_app(&app, |ada| {
        ada.reset_password_token = Some(hash_link_token(&reset, SECRET));
        ada.reset_password_expires_at = soon;
    })
    .await?;
    let wrong = with_password("backupCode", "AAAA-BBBB-CCCC");
    for _ in 1..=4 {
        let (status, _, answer) = app.post(BACKUP_CODE, wrong.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    // The last of them after an emailed link: she is told to see to her
    // mailbox first.
    let mut ada = app.account(ADA).await?;
    ada.magic_link_token = Some(hash_link_token(&link, SECRET));
    ada.magic_link_expires_at = soon;
    app.store.upsert_user(ada).await?;
    let by_link = json!({ "data": { "magicLinkToken": link, "backupCode": "AAAA-BBBB-CCCC" } });
    let (status, _, answer) = app.post(BACKUP_CODE, by_link).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let waits_began = AccountSecurityEvent::WrongTwoFactorCodes {
        in_a_row: 5,
        begun_with: SignInBegunWith::EmailedLink,
    };
    assert_eq!(told(&app).await?, [waits_began]);

    let (status, _, answer) = app.post(BACKUP_CODE, wrong.clone()).await?;
    let message = "Too many wrong backup codes have been entered for this account. Please wait 1 minute before you try another one. If you did not enter these codes, reset your password.";
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(answer, json!({ "message": message }));

    let body = json!({ "data": { "resetPasswordToken": reset, "password": password() } });
    let (status, _, answer) = app.post("/api/identity/reset-password", body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, _, answer) = app.post(BACKUP_CODE, wrong).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let right = with_password("code", &generate_totp_code(&secret, now()?)?);
    let (status, _, answer) = app.post(APP_CODE, right).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// A cache nobody can reach.
#[derive(Debug)]
struct Unreachable;

fn unreachable_cache<T>() -> Result<T, CacheError> {
    Err(CacheError::Backend("Valkey did not answer".to_string()))
}

#[async_trait]
impl CacheBackend for Unreachable {
    async fn get(&self, _: &str) -> Result<Option<String>, CacheError> {
        unreachable_cache()
    }
    async fn set(&self, _: &str, _: String, _: std::time::Duration) -> Result<(), CacheError> {
        unreachable_cache()
    }
    async fn delete(&self, _: &str) -> Result<(), CacheError> {
        unreachable_cache()
    }
}

#[async_trait]
impl AtomicCacheBackend for Unreachable {
    async fn set_if_absent(
        &self,
        _: &str,
        _: String,
        _: std::time::Duration,
    ) -> Result<bool, CacheError> {
        unreachable_cache()
    }
    async fn take(&self, _: &str) -> Result<Option<String>, CacheError> {
        unreachable_cache()
    }
    async fn delete_if_value(&self, _: &str, _: &str) -> Result<bool, CacheError> {
        unreachable_cache()
    }
    async fn start_paced_attempt(
        &self,
        _: &str,
        _: i64,
        _: &AttemptPace,
    ) -> Result<PacedAttempt, CacheError> {
        unreachable_cache()
    }
}

async fn no_code_is_checked_while_wrong_ones_cannot_be_counted() -> TestResult {
    let wrong_codes = TwoFactorWrongCodes::new(Arc::new(Unreachable));
    let app = App::new()?.changed(|state| state.with_wrong_codes(wrong_codes))?;
    let (ada, secret) = ada_with_an_app(&app, |_| ()).await?;
    let codes = generate_backup_codes(&ada.id, SECRET);
    let (code, hash) = codes.first().ok_or("no backup code")?;
    app.store
        .add_backup_codes(&ada.id, std::slice::from_ref(hash))
        .await?;
    let right = generate_totp_code(&secret, now()?)?;
    for (route, body) in [
        (APP_CODE, with_password("code", &right)),
        (BACKUP_CODE, with_password("backupCode", code)),
    ] {
        let (status, headers, answer) = app.post(route, body).await?;
        let message = "Unable to sign you in right now. Please try again shortly.";
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{route}");
        assert_eq!(answer, json!({ "message": message }), "{route}");
        assert!(!is_signed_in(&headers, &answer));
    }
    assert_eq!(app.store.count_unused_backup_codes(&ada.id).await?, 1);
    assert_eq!(told(&app).await?, []);
    Ok(())
}

/// The server asks two-factor authentication of its master admins: one who
/// signed in with it keeps it on when the server stops asking. Somebody it is
/// not asked of is left as they were.
async fn two_factor_the_server_asks_of_an_admin_becomes_their_own() -> TestResult {
    for is_master_admin in [true, false] {
        let app = App::new()?;
        app.store.set_global_settings(GlobalAuthSettings {
            require_two_factor_for_master_admins: true,
            ..GlobalAuthSettings::default()
        });
        let email = format!("{is_master_admin}@example.com");
        let (ada, secret) = ada_with_an_app(&app, |ada| {
            ada.email.clone_from(&email);
            ada.is_master_admin = is_master_admin;
            ada.enable_two_factor_auth = false;
        })
        .await?;
        let mut right = with_password("code", &generate_totp_code(&secret, now()?)?);
        right["data"]["email"] = json!(email);
        let (status, _, answer) = app.post(APP_CODE, right).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let kept = app.store.find_user_by_id(&ada.id).await?.ok_or("account")?;
        assert_eq!(kept.enable_two_factor_auth, is_master_admin);
    }
    Ok(())
}

ou_auth::twin_tests!(
    wrong_codes_slow_the_account_down_and_its_owner_is_told,
    a_code_of_an_authenticator_app_signs_in_once,
    wrong_backup_codes_wait_too_and_a_new_password_ends_the_wait,
    no_code_is_checked_while_wrong_ones_cannot_be_counted,
    two_factor_the_server_asks_of_an_admin_becomes_their_own,
);
