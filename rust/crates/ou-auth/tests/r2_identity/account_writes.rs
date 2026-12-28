//! A route changes of an account only what it means to, and one server has
//! one first account.

use crate::common::{user, App, TestResult};
use crate::first_account::{setup_token, sign_up};
use axum::http::StatusCode;
use ou_auth::first_admin::FIRST_ACCOUNT_MADE_MESSAGE;
use ou_auth::router::{GlobalAuthSettings, IdentityStore};
use serde_json::json;

const ADA: &str = "ada@example.com";

/// Between the read and the write of "Forgot password" an admin blocks the
/// person, takes their admin's right away, and they choose a new password.
async fn a_write_leaves_what_somebody_else_changed_since_the_read() -> TestResult {
    let app = App::new()?;
    let mut ada = user(ADA, "Old-Password-1")?;
    ada.is_master_admin = true;
    let read = app.store.upsert_user(ada).await?;

    let mut meanwhile = user(ADA, "New-Password-1")?;
    meanwhile.id.clone_from(&read.id);
    meanwhile.is_blocked = true;
    meanwhile.enable_two_factor_auth = true;
    meanwhile.is_email_verified = false;
    app.store.upsert_user(meanwhile.clone()).await?;

    let mut changed = read.clone();
    changed.reset_password_token = Some("a-hash".to_string());
    changed.name = "Ada Lovelace".to_string();
    app.store.update_user(&read, &changed).await?;

    let kept = app.account(ADA).await?;
    assert_eq!(kept.reset_password_token.as_deref(), Some("a-hash"));
    assert_eq!(kept.name, "Ada Lovelace");
    assert!(kept.is_blocked && kept.enable_two_factor_auth);
    assert!(!kept.is_master_admin && !kept.is_email_verified);
    assert_eq!(kept.password_hash, meanwhile.password_hash);
    assert_eq!(kept.password_salt, meanwhile.password_salt);

    // What a route clears is cleared.
    let mut cleared = kept.clone();
    cleared.reset_password_token = None;
    app.store.update_user(&kept, &cleared).await?;
    assert_eq!(app.account(ADA).await?.reset_password_token, None);

    // An account deleted since is not made again.
    let gone = user("gone@example.com", "Old-Password-1")?;
    let mut changed = gone.clone();
    changed.name = "Back".to_string();
    app.store.update_user(&gone, &changed).await?;
    assert!(app.store.find_user_by_id(&gone.id).await?.is_none());
    Ok(())
}

async fn of_two_first_sign_ups_at_once_one_makes_the_admin() -> TestResult {
    let app = App::new()?;
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some(setup_token()),
        ..GlobalAuthSettings::default()
    });
    let sign_up = |email: &'static str| {
        let body = sign_up(email, json!({ "setupToken": setup_token() }));
        app.post("/api/identity/signup", body)
    };
    let emails = ["a@example.com", "b@example.com", "c@example.com"];
    let (a, b, c) = tokio::join!(sign_up(emails[0]), sign_up(emails[1]), sign_up(emails[2]));
    let mut admins = 0;
    for (email, answer) in emails.into_iter().zip([a, b, c]) {
        let (status, _, answer) = answer?;
        if status == StatusCode::OK {
            admins += usize::from(app.account(email).await?.is_master_admin);
        } else {
            let made = json!({ "message": FIRST_ACCOUNT_MADE_MESSAGE });
            assert_eq!((status, answer), (StatusCode::BAD_REQUEST, made));
            assert!(app.store.find_user_by_email(email).await?.is_none());
        }
    }
    assert_eq!(admins, 1);

    // Once there is one, no other is saved as the first.
    let mut late = user("late@example.com", "New-Password-1")?;
    late.is_master_admin = true;
    assert!(app.store.create_first_user(late, None).await?.is_none());
    let late = app.store.find_user_by_email("late@example.com").await?;
    assert!(late.is_none());
    Ok(())
}

ou_auth::twin_tests!(
    a_write_leaves_what_somebody_else_changed_since_the_read,
    of_two_first_sign_ups_at_once_one_makes_the_admin,
);
