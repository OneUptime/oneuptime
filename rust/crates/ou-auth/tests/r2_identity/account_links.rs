//! Password reset and sign-in links, minted, kept, mailed and spent as
//! Node's `/forgot-password`, `/reset-password`, `/send-magic-link` and
//! `/login-with-magic-link` do.

use crate::common::{sends_email, user, App, TestResult, PROJECT, SECRET, TEAM};
use crate::verification_link::open;
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_auth::account_links::{
    EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE, MAGIC_LINK_INVALID_MESSAGE, RESET_LINK_INVALID_MESSAGE,
    VERIFICATION_LINK_INVALID_MESSAGE,
};
use ou_auth::account_mail::{
    AccountMail, AccountMailError, AccountMailKind, AccountMailer, AccountSecurityEvent,
    AccountSecurityMail, ExtendedAccountMail, InMemoryAccountMailer,
};
use ou_auth::crypto_tokens::{
    generate_totp_code, generate_totp_secret, totp_otp_url, SIGN_IN_AUTHENTICATOR_APP_NAME,
};
use ou_auth::pg_store::IDENTITY_STORE_UNAVAILABLE_MESSAGE;
use ou_auth::request_origin::RequestOriginEmailVars;
use ou_auth::router::{
    EmailVerificationTokenRecord, GlobalAuthSettings, IdentityStore, InvitationRecord,
    TotpAuthenticatorRecord, UserRecord,
};
use ou_auth::server_sending::ServerEmailConfig;
use ou_auth::AuthError;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::sync::Notify;
use uuid::Uuid;

const SERVER: &str = "https://oneuptime.example.com";

/// What Node keeps of a link's token: `HashedString.hashValue(token,
/// EncryptionSecret)`, the SHA-256 of the secret and the token.
fn node_hash(token: &str) -> String {
    hex::encode(Sha256::digest(format!("{SECRET}{token}").as_bytes()))
}

/// The token of `mail`'s link to `page`, checking the link is Node's.
pub fn token_of(mail: &AccountMail, page: &str) -> Result<String, Box<dyn std::error::Error>> {
    let link = mail.link.as_deref().ok_or("no link")?;
    let token = link
        .strip_prefix(&format!("{SERVER}/accounts/{page}/"))
        .ok_or("not the page's link")?;
    assert!(uuid::Uuid::parse_str(token).is_ok(), "{link}");
    Ok(token.to_string())
}

/// Whether `at` is `lifetime` from now, give or take a minute.
fn is_in(at: Option<DateTime<Utc>>, lifetime: Duration) -> bool {
    let due = Utc::now() + lifetime;
    at.is_some_and(|at| (at - due).num_seconds().abs() < 60)
}

fn message(text: &str) -> Value {
    json!({ "message": text })
}

async fn a_reset_link_is_mailed_kept_as_its_hash_and_works_once_for_a_day() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    app.store
        .upsert_user(user("ada@example.com", "Old-Password-1")?)
        .await?;
    let forgot = "/api/identity/forgot-password";
    let reset = "/api/identity/reset-password";

    for email in ["Ada@Example.com", "nobody@example.com"] {
        let (status, _, body) = app
            .post(forgot, json!({ "data": { "email": email } }))
            .await?;
        assert_eq!((status, body), (StatusCode::OK, json!({})), "{email}");
    }
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::ForgotPassword);
    assert_eq!(sent[0].to, "ada@example.com");
    assert_eq!(sent[0].subject, "Password Reset Request for OneUptime");
    let token = token_of(&sent[0], "reset-password")?;
    let kept = app.account("ada@example.com").await?;
    assert_eq!(kept.reset_password_token, Some(node_hash(&token)));
    assert!(is_in(kept.reset_password_expires_at, Duration::days(1)));

    let (status, _, body) = app
        .post(reset, json!({ "data": { "password": "x" } }))
        .await?;
    let incomplete = "This password reset link is incomplete. Open the link from the email again, or ask for a new one on the Forgot Password page.";
    assert_eq!(
        (status, body),
        (StatusCode::BAD_REQUEST, message(incomplete))
    );

    let new_password =
        json!({ "data": { "resetPasswordToken": token, "password": "New-Password-2026!" } });
    let (status, _, body) = app.post(reset, new_password.clone()).await?;
    assert_eq!((status, body), (StatusCode::OK, json!({})));
    let account = app.account("ada@example.com").await?;
    assert_eq!(account.reset_password_token, None);
    assert_eq!(account.reset_password_expires_at, None);
    assert!(account.is_email_verified);
    let sign_in =
        json!({ "data": { "email": "ada@example.com", "password": "New-Password-2026!" } });
    assert_eq!(
        app.post("/api/identity/login", sign_in).await?.0,
        StatusCode::OK
    );

    // Once.
    let (status, _, body) = app.post(reset, new_password).await?;
    let used =
        "This password reset link has already been used or is not valid. Ask for a new link.";
    assert_eq!((status, body), (StatusCode::BAD_REQUEST, message(used)));

    // For a day.
    app.post(forgot, json!({ "data": { "email": "ada@example.com" } }))
        .await?;
    let token = token_of(
        app.outbox().await?.last().ok_or("no email")?,
        "reset-password",
    )?;
    let mut account = app.account("ada@example.com").await?;
    account.reset_password_expires_at = Some(Utc::now() - Duration::seconds(1));
    app.store.upsert_user(account).await?;
    let late = json!({ "data": { "resetPasswordToken": token, "password": "Late-Password-3" } });
    let (status, _, body) = app.post(reset, late).await?;
    let expired =
        "This password reset link has expired. Reset links work for one day. Ask for a new link.";
    assert_eq!((status, body), (StatusCode::BAD_REQUEST, message(expired)));
    Ok(())
}

async fn an_account_with_no_password_is_sent_its_first_and_sso_accounts_nothing() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let mut invited = user("invited@example.com", "unused")?;
    invited.password_hash = String::new();
    app.store.upsert_user(invited).await?;
    let forgot = "/api/identity/forgot-password";

    app.post(
        forgot,
        json!({ "data": { "email": "invited@example.com" } }),
    )
    .await?;
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::SetPassword);
    assert_eq!(sent[0].subject, "Set Your Password for OneUptime");
    let token = token_of(&sent[0], "set-password")?;
    let kept = app.account("invited@example.com").await?;
    assert_eq!(kept.reset_password_token, Some(node_hash(&token)));
    assert!(is_in(kept.reset_password_expires_at, Duration::days(7)));

    // While the server requires single sign-on, only a master admin is sent one.
    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    });
    app.store
        .upsert_user(user("member@example.com", "Member-Password-1")?)
        .await?;
    let mut admin = user("admin@example.com", "Admin-Password-1")?;
    admin.is_master_admin = true;
    app.store.upsert_user(admin).await?;
    for email in ["member@example.com", "admin@example.com"] {
        let (status, _, body) = app
            .post(forgot, json!({ "data": { "email": email } }))
            .await?;
        assert_eq!((status, body), (StatusCode::OK, json!({})), "{email}");
    }
    let sent = app.outbox().await?;
    let to: Vec<&str> = sent.iter().map(|mail| mail.to.as_str()).collect();
    assert_eq!(to, ["invited@example.com", "admin@example.com"]);
    assert_eq!(
        app.account("member@example.com")
            .await?
            .reset_password_token,
        None
    );
    Ok(())
}

async fn a_sign_in_link_is_mailed_kept_as_its_hash_and_signs_in_once() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let mut ada = user("ada@example.com", "Ada-Password-1")?;
    ada.is_email_verified = false;
    app.store.upsert_user(ada).await?;
    let mut blocked = user("blocked@example.com", "Blocked-Password-1")?;
    blocked.is_blocked = true;
    app.store.upsert_user(blocked).await?;
    let mut invited = user("invited@example.com", "unused")?;
    invited.password_hash = String::new();
    app.store.upsert_user(invited).await?;
    let send = "/api/identity/send-magic-link";
    let sign_in = "/api/identity/login-with-magic-link";

    let addresses = [
        "ada@example.com",
        "blocked@example.com",
        "invited@example.com",
        "nobody@example.com",
        "ada@example.com",
    ];
    for email in addresses {
        let (status, _, body) = app
            .post(send, json!({ "data": { "email": email } }))
            .await?;
        assert_eq!((status, body), (StatusCode::OK, json!({})), "{email}");
    }
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent
        .iter()
        .all(|mail| mail.kind == AccountMailKind::MagicLink
            && mail.to == "ada@example.com"
            && mail.subject == "Sign in to OneUptime"));
    let first = token_of(&sent[0], "magic-link-login")?;
    let latest = token_of(&sent[1], "magic-link-login")?;
    let kept = app.account("ada@example.com").await?;
    assert_eq!(kept.magic_link_token, Some(node_hash(&latest)));
    assert!(is_in(kept.magic_link_expires_at, Duration::minutes(15)));

    // Only the latest link works, as its owner may have pasted it.
    let invalid = message(
        "This sign-in link has expired or has already been used. Please ask for a new one.",
    );
    let (status, _, body) = app
        .post(sign_in, json!({ "data": { "magicLinkToken": first } }))
        .await?;
    assert_eq!((status, body), (StatusCode::BAD_REQUEST, invalid.clone()));
    let pasted = format!("  {}  ", latest.to_uppercase());
    let (status, _, body) = app
        .post(sign_in, json!({ "data": { "magicLinkToken": pasted } }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let account = app.account("ada@example.com").await?;
    assert!(account.is_email_verified);
    assert_eq!(account.magic_link_token, None);
    // Nobody had ever signed in with its password, so that is gone, and its owner is told.
    let told = app.outbox().await?;
    assert_eq!(told.len(), 3, "{told:?}");
    assert_eq!(told[2].kind, AccountMailKind::SignUpPasswordRemoved);
    let (status, _, body) = app
        .post(sign_in, json!({ "data": { "magicLinkToken": latest } }))
        .await?;
    assert_eq!((status, body), (StatusCode::BAD_REQUEST, invalid.clone()));

    // A link that has run out, or a token that is not one.
    app.post(send, json!({ "data": { "email": "ada@example.com" } }))
        .await?;
    let token = token_of(
        app.outbox().await?.last().ok_or("no email")?,
        "magic-link-login",
    )?;
    let mut account = app.account("ada@example.com").await?;
    account.magic_link_expires_at = Some(Utc::now() - Duration::seconds(1));
    app.store.upsert_user(account).await?;
    for carried in [json!(token), json!(42), json!("not-a-token"), Value::Null] {
        let (status, _, body) = app
            .post(sign_in, json!({ "data": { "magicLinkToken": carried } }))
            .await?;
        assert_eq!(
            (status, body),
            (StatusCode::BAD_REQUEST, invalid.clone()),
            "{carried}"
        );
    }
    Ok(())
}

/// Asks to move the account `id` to `address`: the token of the link sent there.
async fn ask_for_address(
    app: &App,
    id: &str,
    address: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    app.store
        .set_user_pending_email_change(id, Some(address))
        .await?;
    let token = Uuid::new_v4().to_string();
    app.store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: token.clone(),
            user_id: id.to_string(),
            email: address.to_string(),
            expires_at: Utc::now() + Duration::hours(1),
            created_at: Utc::now(),
        })
        .await?;
    Ok(token)
}

/// Opens the link of `token` in a browser that is signed in to the account `id`.
async fn open_address_link(
    app: &App,
    id: &str,
    token: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let session = app.store.create_session(id, true, None, None).await?;
    let kept = format!("user-refresh-token={}", session.refresh_token);
    let (status, _, body) = open(app, token, json!({}), &[kept]).await?;
    Ok((status, body))
}

/// Confirms `address` as the new one of the account `id`, with the link sent to it.
async fn confirm_address(
    app: &App,
    id: &str,
    address: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let token = ask_for_address(app, id, address).await?;
    open_address_link(app, id, &token).await
}

/// Whoever still reads the mailbox an account left cannot take it with a link they asked for
/// before.
async fn a_new_address_ends_the_links_sent_to_the_old_one() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let ada = user("ada@example.com", "Ada-Password-1")?;
    let ada = app.store.upsert_user(ada).await?.id;
    app.store
        .upsert_user(user("grace@example.com", "Grace-Password-1")?)
        .await?;
    for route in ["forgot-password", "send-magic-link"] {
        let asked = json!({ "data": { "email": "ada@example.com" } });
        app.post(&format!("/api/identity/{route}"), asked).await?;
        app.outbox().await?;
    }
    let sent = app.outbox().await?;
    let reset = token_of(&sent[0], "reset-password")?;
    let sign_in = token_of(&sent[1], "magic-link-login")?;
    let links = |account: UserRecord| {
        (
            (
                account.reset_password_token,
                account.reset_password_expires_at,
            ),
            (account.magic_link_token, account.magic_link_expires_at),
        )
    };
    let both = links(app.account("ada@example.com").await?);
    assert!(
        both.0 .0.is_some() && both.1 .0.is_some(),
        "both links work"
    );

    // The address the account has already ends neither, and nor does one somebody else took
    // since the link was opened.
    let (status, body) = confirm_address(&app, &ada, "ada@example.com").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    app.store
        .set_user_pending_email_change(&ada, Some("grace@example.com"))
        .await?;
    let taken = app
        .store
        .confirm_user_email_change(&ada, "grace@example.com")
        .await;
    assert!(
        matches!(&taken, Err(AuthError::BadData(said)) if said == EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE),
        "{taken:?}"
    );
    assert_eq!(links(app.account("ada@example.com").await?), both);

    let (status, body) = confirm_address(&app, &ada, "ada@new.example.com").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["_miscData"]["emailChanged"], json!(true));
    let spends = [
        (
            "reset-password",
            json!({ "resetPasswordToken": reset, "password": "Somebody-Elses-1" }),
            RESET_LINK_INVALID_MESSAGE,
        ),
        (
            "login-with-magic-link",
            json!({ "magicLinkToken": sign_in }),
            MAGIC_LINK_INVALID_MESSAGE,
        ),
    ];
    for (route, data, refusal) in spends {
        let (status, _, body) = app
            .post(&format!("/api/identity/{route}"), json!({ "data": data }))
            .await?;
        assert_eq!(
            (status, body),
            (StatusCode::BAD_REQUEST, message(refusal)),
            "{route}"
        );
    }
    let own = json!({ "data": { "email": "ada@new.example.com", "password": "Ada-Password-1" } });
    let (status, _, body) = app.post("/api/identity/login", own).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// An account stays with whoever chose its newest password: a move to another address asked for
/// before is not confirmed after it.
async fn a_new_password_ends_a_change_of_address_that_waits() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let ada = user("ada@example.com", "Ada-Password-1")?;
    let ada = app.store.upsert_user(ada).await?;
    let link = ask_for_address(&app, &ada.id, "ada@new.example.com").await?;

    // The same password, hashed again, is no new one.
    let (hash, salt) = (&ada.password_hash, ada.password_salt.as_deref());
    app.store
        .upgrade_password_hash(&ada.id, hash, salt, hash, salt.unwrap_or_default())
        .await?;
    let waiting = app.store.find_user_pending_email_change(&ada.id).await?;
    assert_eq!(waiting.as_deref(), Some("ada@new.example.com"));

    let asked = json!({ "data": { "email": "ada@example.com" } });
    app.post("/api/identity/forgot-password", asked).await?;
    let sent = app.outbox().await?;
    let reset = token_of(sent.last().ok_or("no email")?, "reset-password")?;
    let chosen = json!({ "resetPasswordToken": reset, "password": "a quiet harbour at dusk" });
    let (status, _, body) = app
        .post("/api/identity/reset-password", json!({ "data": chosen }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let refused = open_address_link(&app, &ada.id, &link).await?;
    let invalid = message(VERIFICATION_LINK_INVALID_MESSAGE);
    assert_eq!(refused, (StatusCode::BAD_REQUEST, invalid));
    assert_eq!(app.account("ada@example.com").await?.id, ada.id);
    let waiting = app.store.find_user_pending_email_change(&ada.id).await?;
    assert_eq!(waiting, None);

    // One asked for since is confirmed as any other.
    let (status, body) = confirm_address(&app, &ada.id, "ada@new.example.com").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(app.account("ada@new.example.com").await?.id, ada.id);
    Ok(())
}

async fn a_sign_in_link_is_spent_only_once_its_second_step_passes() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let secret = generate_totp_secret();
    let mut ada = user("ada@example.com", "Ada-Password-1")?;
    ada.enable_two_factor_auth = true;
    let ada = app.store.upsert_user(ada).await?;
    let authenticator = uuid::Uuid::new_v4().to_string();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: authenticator.clone(),
            user_id: ada.id,
            name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
            secret: secret.clone(),
            otp_url: totp_otp_url(&secret, "ada@example.com"),
            is_verified: true,
        })
        .await?;
    app.post(
        "/api/identity/send-magic-link",
        json!({ "data": { "email": "ada@example.com" } }),
    )
    .await?;
    let token = token_of(
        app.outbox().await?.last().ok_or("no email")?,
        "magic-link-login",
    )?;

    let link = json!({ "data": { "magicLinkToken": token } });
    let (status, _, body) = app
        .post("/api/identity/login-with-magic-link", link)
        .await?;
    assert_eq!(status, StatusCode::OK);
    // Node's answer names the authenticator a code is asked of.
    let listed = &body["_miscData"]["totpAuthList"];
    assert_eq!(listed[0]["_id"], json!(authenticator), "{body}");
    assert!(app
        .account("ada@example.com")
        .await?
        .magic_link_token
        .is_some());

    let step = "/api/identity/verify-totp-auth";
    let wrong = json!({ "data": {
        "magicLinkToken": token,
        "code": "000000",
        "twoFactorAuthId": authenticator,
    } });
    assert_eq!(app.post(step, wrong).await?.0, StatusCode::BAD_REQUEST);
    assert!(app
        .account("ada@example.com")
        .await?
        .magic_link_token
        .is_some());

    let now = u64::try_from(Utc::now().timestamp())?;
    let code = generate_totp_code(&secret, now)?;
    let right = json!({ "data": {
        "magicLinkToken": token,
        "code": code,
        "twoFactorAuthId": authenticator,
    } });
    let (status, _, body) = app.post(step, right.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(app.account("ada@example.com").await?.magic_link_token, None);
    assert_eq!(app.post(step, right).await?.0, StatusCode::BAD_REQUEST);
    Ok(())
}

/// While a master admin has sign-in links turned off (`GlobalConfig.
/// disableMagicLinkLogin`), none is sent, and none signs anybody in - one
/// sent before they were turned off included, at every step - and the
/// link is not spent. A password still signs in, and once they are on
/// again the link works.
async fn while_sign_in_links_are_turned_off_none_is_sent_or_signs_anyone_in() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let secret = generate_totp_secret();
    let mut ada = user("ada@example.com", "Ada-Password-1")?;
    ada.enable_two_factor_auth = true;
    let ada = app.store.upsert_user(ada).await?;
    let authenticator = uuid::Uuid::new_v4().to_string();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: authenticator.clone(),
            user_id: ada.id,
            name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
            secret: secret.clone(),
            otp_url: totp_otp_url(&secret, "ada@example.com"),
            is_verified: true,
        })
        .await?;
    let send = "/api/identity/send-magic-link";
    let first_step = "/api/identity/login-with-magic-link";
    let second_step = "/api/identity/verify-totp-auth";
    app.post(send, json!({ "data": { "email": "ada@example.com" } }))
        .await?;
    let token = token_of(
        app.outbox().await?.last().ok_or("no email")?,
        "magic-link-login",
    )?;

    let turned_off =
        "Sign-in links are turned off on this server. Please sign in with your email and password.";
    app.store.set_global_settings(GlobalAuthSettings {
        disable_magic_link_login: true,
        ..GlobalAuthSettings::default()
    });
    for email in ["ada@example.com", "nobody@example.com"] {
        let (status, _, body) = app
            .post(send, json!({ "data": { "email": email } }))
            .await?;
        let thrown = json!({ "error": turned_off });
        assert_eq!((status, body), (StatusCode::BAD_REQUEST, thrown), "{email}");
    }
    assert_eq!(app.outbox().await?.len(), 1);
    let code = || -> Result<String, Box<dyn std::error::Error>> {
        let now = u64::try_from(Utc::now().timestamp())?;
        Ok(generate_totp_code(&secret, now)?)
    };
    let link = json!({ "data": { "magicLinkToken": token } });
    let step = json!({ "data": {
        "magicLinkToken": token,
        "code": code()?,
        "twoFactorAuthId": authenticator,
    } });
    for (route, body) in [(first_step, &link), (second_step, &step)] {
        let (status, _, answer) = app.post(route, body.clone()).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, message(turned_off)),
            "{route}"
        );
    }
    assert!(app
        .account("ada@example.com")
        .await?
        .magic_link_token
        .is_some());
    let password = json!({ "data": { "email": "ada@example.com", "password": "Ada-Password-1" } });
    assert_eq!(
        app.post("/api/identity/login", password).await?.0,
        StatusCode::OK
    );

    app.store.set_global_settings(GlobalAuthSettings::default());
    assert_eq!(app.post(first_step, link).await?.0, StatusCode::OK);
    let step = json!({ "data": {
        "magicLinkToken": token,
        "code": code()?,
        "twoFactorAuthId": authenticator,
    } });
    let (status, _, body) = app.post(second_step, step).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(app.account("ada@example.com").await?.magic_link_token, None);
    Ok(())
}

/// `#13891`: `/reset-password` enforces `NewPasswordRule` (15-100 chars, not
/// predictable) after checking token validity & expiry, without spending the
/// token on a rejected password, and clears any pending magic link on success.
async fn reset_password_enforces_password_rule_and_clears_pending_magic_link() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    app.store
        .upsert_user(user("ada@example.com", "Old-Strong-Password-1!")?)
        .await?;

    // Request both a reset link and a magic link.
    let (st, _, _) = app
        .post(
            "/api/identity/forgot-password",
            json!({ "data": { "email": "ada@example.com" } }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let reset_token = token_of(
        app.outbox().await?.last().ok_or("no reset email")?,
        "reset-password",
    )?;

    let (st, _, _) = app
        .post(
            "/api/identity/send-magic-link",
            json!({ "data": { "email": "ada@example.com" } }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let magic_token = token_of(
        app.outbox().await?.last().ok_or("no magic link email")?,
        "magic-link-login",
    )?;

    // Weak / predictable passwords are refused without spending the reset token.
    let (st, _, body) = app
        .post(
            "/api/identity/reset-password",
            json!({ "data": { "resetPasswordToken": reset_token, "password": "too-short" } }),
        )
        .await?;
    assert_eq!(
        (st, body),
        (
            StatusCode::BAD_REQUEST,
            message("Password must be at least 15 characters.")
        )
    );
    let (st, _, body) = app
        .post(
            "/api/identity/reset-password",
            json!({ "data": { "resetPasswordToken": reset_token, "password": "password1234567890" } }),
        )
        .await?;
    assert_eq!(
        (st, body),
        (
            StatusCode::BAD_REQUEST,
            message("Choose a less predictable password. Try a few unrelated words.")
        )
    );
    assert!(app
        .account("ada@example.com")
        .await?
        .reset_password_token
        .is_some());

    // Strong password succeeds and clears the pre-existing magic link token.
    let (st, _, body) = app
        .post(
            "/api/identity/reset-password",
            json!({ "data": { "resetPasswordToken": reset_token, "password": "Brand-New-Strong-Pass-99!" } }),
        )
        .await?;
    assert_eq!((st, body), (StatusCode::OK, json!({})));
    let account = app.account("ada@example.com").await?;
    assert!(account.reset_password_token.is_none());
    assert!(account.magic_link_token.is_none());

    // The pre-reset magic link can no longer sign in.
    let (st, _, _) = app
        .post(
            "/api/identity/login-with-magic-link",
            json!({ "data": { "token": magic_token } }),
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    Ok(())
}

/// A reset link that could not end the sessions changed nothing: the old password and the link
/// still work, and nobody is told of a new one. Once it can, it does both.
async fn a_reset_link_that_cannot_end_the_sessions_changes_nothing() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let ada = user("ada@example.com", "Old-Strong-Password-1!")?;
    let ada = app.store.upsert_user(ada).await?;
    app.store.create_session(&ada.id, true, None, None).await?;
    let asked = json!({ "data": { "email": "ada@example.com" } });
    let (status, _, answer) = app.post("/api/identity/forgot-password", asked).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let sent = app.outbox().await?;
    let token = token_of(sent.last().ok_or("no email")?, "reset-password")?;
    let before = serde_json::to_value(app.account("ada@example.com").await?)?;
    let password = "Brand-New-Strong-Pass-99!";
    let chosen = json!({ "data": { "resetPasswordToken": token, "password": password } });

    app.store.simulate_session_revocation_outage(true);
    let (status, _, answer) = app
        .post("/api/identity/reset-password", chosen.clone())
        .await?;
    let refused = (
        StatusCode::SERVICE_UNAVAILABLE,
        message(IDENTITY_STORE_UNAVAILABLE_MESSAGE),
    );
    assert_eq!((status, answer), refused);
    let after = serde_json::to_value(app.account("ada@example.com").await?)?;
    assert_eq!(after, before);
    assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 1);
    assert!(app.mailer.sent_security().is_empty());

    app.store.simulate_session_revocation_outage(false);
    let (status, _, answer) = app.post("/api/identity/reset-password", chosen).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let after = app.account("ada@example.com").await?;
    assert_ne!(after.password_hash, ada.password_hash);
    assert!(after.reset_password_token.is_none());
    assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());
    assert_eq!(app.mailer.sent_security().len(), 1);
    Ok(())
}

const ROUTES: [&str; 2] = [
    "/api/identity/forgot-password",
    "/api/identity/send-magic-link",
];

/// A mail server that takes an email only once it is let to.
#[derive(Debug, Default)]
struct HeldMailer {
    may_send: Notify,
    sent: InMemoryAccountMailer,
}

#[async_trait]
impl AccountMailer for HeldMailer {
    async fn send(&self, mail: AccountMail) {
        self.may_send.notified().await;
        self.sent.send(mail).await;
    }
    async fn try_send(&self, mail: AccountMail) -> Result<(), AccountMailError> {
        self.sent.try_send(mail).await
    }
    async fn is_email_configured(&self) -> Option<bool> {
        self.sent.is_email_configured().await
    }
    async fn send_extended(&self, mail: ExtendedAccountMail) {
        self.sent.send_extended(mail).await;
    }
    async fn send_asked_from(&self, mail: AccountMail, origin: RequestOriginEmailVars) {
        self.may_send.notified().await;
        self.sent.send_asked_from(mail, origin).await;
    }
    async fn send_security(&self, mail: AccountSecurityMail) {
        self.sent.send_security(mail).await;
    }
}

/// An address with an account is answered as soon as one without: its link is
/// emailed after the answer, and says from where and on which device it was
/// asked for.
async fn a_link_is_emailed_after_the_answer_and_says_who_asked() -> TestResult {
    let mailer = Arc::new(HeldMailer::default());
    let held = Arc::clone(&mailer);
    let app = App::new()?.changed(|state| state.with_mailer(held))?;
    sends_email(&app);
    app.store
        .upsert_user(user("ada@example.com", "Old-Password-1")?)
        .await?;
    for (nth, route) in ROUTES.into_iter().enumerate() {
        for email in ["nobody@example.com", "ada@example.com"] {
            let request = Request::builder()
                .method(Method::POST)
                .uri(route)
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::USER_AGENT,
                    "Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0",
                )
                .body(Body::from(
                    json!({ "data": { "email": email } }).to_string(),
                ))?;
            let answer = tokio::time::timeout(StdDuration::from_secs(30), app.send(request));
            let (status, _, body) = answer.await??;
            assert_eq!(
                (status, body.as_slice()),
                (StatusCode::OK, &b"{}"[..]),
                "{route}"
            );
        }
        assert_eq!(mailer.sent.sent().len(), nth, "{route}");
        mailer.may_send.notify_one();
        let done = app.state.after_answer.wait();
        tokio::time::timeout(StdDuration::from_secs(30), done).await?;
        let sent = mailer.sent.sent();
        let mail = sent.last().ok_or("no email")?;
        assert_eq!((sent.len(), mail.to.as_str()), (nth + 1, "ada@example.com"));
        let origins = mailer.sent.origins();
        let origin = origins.last().ok_or("no origin")?;
        assert_eq!(origin.request_device, "Firefox 130 on Linux");
        assert!(origin.requested_at.ends_with("UTC"), "{origin:?}");
    }
    Ok(())
}

/// A server known not to be able to send email tells every address so, and
/// makes no link.
async fn a_server_that_cannot_send_email_says_so_to_every_address() -> TestResult {
    let app = App::new()?;
    app.store
        .set_server_email_config(Some(ServerEmailConfig::default()));
    let ada = user("ada@example.com", "Old-Password-1")?;
    app.store.upsert_user(ada).await?;
    let messages = [
        "This server cannot send email yet, so it cannot email you a link to reset your password. Ask your server's admin to reset your password.",
        "This server cannot send email yet, so it cannot email you a sign-in link. Sign in with your password, or ask your server's admin to let you in.",
    ];
    for (route, message) in ROUTES.into_iter().zip(messages) {
        for email in ["nobody@example.com", "ada@example.com"] {
            let ask = json!({ "data": { "email": email } });
            let (status, _, answer) = app.post(route, ask).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{route} {email}");
            assert_eq!(answer, json!({ "error": message }), "{route} {email}");
        }
    }
    assert!(app.outbox().await?.is_empty());
    let ada = app.account("ada@example.com").await?;
    assert_eq!(
        (ada.reset_password_token, ada.magic_link_token),
        (None, None)
    );
    Ok(())
}

/// `#16132`: `/reset-password` emails `PasswordChanged` only when replacing an
/// existing password, and sets the owner of a newly verified address up to be paged
/// on `/reset-password`, magic-link sign-in, and unclaimed registration-token
/// sign-up, and runs real scrypt timing equalization for no-password magic links.
async fn reset_password_emails_owner_and_verify_paths_seed_notification_defaults() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);

    // 1. Account WITH an existing password (unverified): /reset-password sends
    //    `PasswordChanged` with request origin AND sets them up to be paged.
    let mut ada = user("ada@example.com", "Old-Strong-Password-1!")?;
    ada.is_email_verified = false;
    let reset_token_1 = Uuid::new_v4().to_string();
    ada.reset_password_token = Some(node_hash(&reset_token_1));
    ada.reset_password_expires_at = Some(Utc::now() + Duration::days(1));
    app.store.upsert_user(ada.clone()).await?;
    app.store
        .add_user_to_project_teams(PROJECT, &ada.id, &[TEAM.to_string()])
        .await?;
    if let Some(pg) = app.store.postgres() {
        for table in ["IncidentSeverity", "AlertSeverity"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{table}" ("version", "projectId", "name", "slug", "color", "order")
                   VALUES (1, $1::uuid, 'Critical', 'critical', '#dc2626', 1)"#
            )))
            .bind(PROJECT)
            .execute(pg.pool())
            .await?;
        }
    }

    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/reset-password")
        .header(header::CONTENT_TYPE, "application/json")
        .header(
            header::USER_AGENT,
            "Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0",
        )
        .body(Body::from(
            json!({ "data": {
                "resetPasswordToken": reset_token_1,
                "password": "Replaced-Strong-Password-99!",
            } })
            .to_string(),
        ))?;
    let (status, _, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::OK);

    let security = app.mailer.sent_security();
    assert_eq!(security.len(), 1, "{security:?}");
    assert_eq!(security[0].to, "ada@example.com");
    assert_eq!(security[0].event, AccountSecurityEvent::PasswordChanged);
    assert_eq!(security[0].origin.request_device, "Firefox 130 on Linux");
    assert!(security[0].origin.requested_at.ends_with("UTC"));

    if let Some(pg) = app.store.postgres() {
        let settings_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "userId" = $1::uuid AND "projectId" = $2::uuid"#,
        )
        .bind(&ada.id)
        .bind(PROJECT)
        .fetch_one(pg.pool())
        .await?;
        assert_eq!(settings_count, 56);
    } else {
        assert!(app.store.email_verified_events().contains(&ada.id));
    }

    // 2. Account WITHOUT an existing password setting its first password via
    //    /reset-password: must NOT send PasswordChanged, and MUST set them up.
    let mut first = user("first@example.com", "unused")?;
    first.password_hash = String::new();
    first.password_salt = None;
    first.is_email_verified = false;
    let first_token = Uuid::new_v4().to_string();
    first.reset_password_token = Some(node_hash(&first_token));
    first.reset_password_expires_at = Some(Utc::now() + Duration::days(1));
    app.store.upsert_user(first.clone()).await?;
    app.store
        .add_user_to_project_teams(PROJECT, &first.id, &[TEAM.to_string()])
        .await?;

    let (status, _, _) = app
        .post(
            "/api/identity/reset-password",
            json!({ "data": {
                "resetPasswordToken": first_token,
                "password": "First-Strong-Password-88!",
            } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    // Still only Ada's PasswordChanged email (first password never sends it).
    assert_eq!(app.mailer.sent_security().len(), 1);
    if let Some(pg) = app.store.postgres() {
        let settings_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "userId" = $1::uuid AND "projectId" = $2::uuid"#,
        )
        .bind(&first.id)
        .bind(PROJECT)
        .fetch_one(pg.pool())
        .await?;
        assert_eq!(settings_count, 56);
    } else {
        assert!(app.store.email_verified_events().contains(&first.id));
    }

    // 3. Magic-link sign-in for an unverified user marks email verified and sets them up.
    let mut magic_user = user("magic@example.com", "Magic-User-Pass-77!")?;
    magic_user.is_email_verified = false;
    let magic_token = Uuid::new_v4().to_string();
    magic_user.magic_link_token = Some(node_hash(&magic_token));
    magic_user.magic_link_expires_at = Some(Utc::now() + Duration::minutes(15));
    app.store.upsert_user(magic_user.clone()).await?;
    app.store
        .add_user_to_project_teams(PROJECT, &magic_user.id, &[TEAM.to_string()])
        .await?;

    let (status, _, body) = app
        .post(
            "/api/identity/login-with-magic-link",
            json!({ "data": { "magicLinkToken": magic_token } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(app.account("magic@example.com").await?.is_email_verified);
    if let Some(pg) = app.store.postgres() {
        let settings_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "userId" = $1::uuid AND "projectId" = $2::uuid"#,
        )
        .bind(&magic_user.id)
        .bind(PROJECT)
        .fetch_one(pg.pool())
        .await?;
        assert_eq!(settings_count, 56);
    } else {
        assert!(app.store.email_verified_events().contains(&magic_user.id));
    }

    // 4. Magic-link sign-in on an account with empty password_hash refuses with Node's
    //    error message after running real scrypt timing equalization.
    let mut no_pw = user("nopw@example.com", "unused")?;
    no_pw.password_hash = String::new();
    no_pw.password_salt = None;
    let no_pw_token = Uuid::new_v4().to_string();
    no_pw.magic_link_token = Some(node_hash(&no_pw_token));
    no_pw.magic_link_expires_at = Some(Utc::now() + Duration::minutes(15));
    app.store.upsert_user(no_pw).await?;
    let (status, _, body) = app
        .post(
            "/api/identity/login-with-magic-link",
            json!({ "data": { "magicLinkToken": no_pw_token } }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, message("Email or password does not match."));

    // 5. Unclaimed-account sign-up with registrationToken accepts the invitation
    //    and sets them up.
    let mut invited = user("invited@example.com", "unused")?;
    invited.password_hash = String::new();
    invited.password_salt = None;
    invited.is_email_verified = false;
    app.store.upsert_user(invited.clone()).await?;
    let reg_token = Uuid::new_v4().to_string();
    app.store.seed_invitation(InvitationRecord {
        token: Uuid::new_v4().to_string(),
        email: "invited@example.com".to_string(),
        project_id: PROJECT.to_string(),
        team_id: TEAM.to_string(),
        accepted: false,
    });
    app.store
        .save_email_verification_token(EmailVerificationTokenRecord {
            token: reg_token.clone(),
            user_id: invited.id.clone(),
            email: "invited@example.com".to_string(),
            expires_at: Utc::now() + Duration::days(7),
            created_at: Utc::now(),
        })
        .await?;
    let (status, _, body) = app
        .post(
            "/api/identity/signup",
            json!({
                "data": {
                    "email": "invited@example.com",
                    "name": "Invited Person",
                    "password": "Invited-Strong-Password-55!",
                },
                "miscDataProps": {
                    "registrationToken": reg_token,
                    "invitationProjectId": PROJECT,
                },
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    if let Some(pg) = app.store.postgres() {
        let settings_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "userId" = $1::uuid AND "projectId" = $2::uuid"#,
        )
        .bind(&invited.id)
        .bind(PROJECT)
        .fetch_one(pg.pool())
        .await?;
        assert_eq!(settings_count, 56);
        // Each of them is paged by email for incidents, alerts and their episodes.
        for person in [&ada.id, &first.id, &magic_user.id, &invited.id] {
            let rules: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(COALESCE("incidentSeverityId", "alertSeverityId"))
                   FROM "UserNotificationRule" WHERE "userId" = $1::uuid AND "projectId" = $2::uuid"#,
            )
            .bind(person)
            .bind(PROJECT)
            .fetch_one(pg.pool())
            .await?;
            assert_eq!(rules, 4);
        }
    } else {
        assert!(app.store.email_verified_events().contains(&invited.id));
    }

    Ok(())
}

ou_auth::twin_tests!(
    a_link_is_emailed_after_the_answer_and_says_who_asked,
    a_server_that_cannot_send_email_says_so_to_every_address,
    a_reset_link_is_mailed_kept_as_its_hash_and_works_once_for_a_day,
    an_account_with_no_password_is_sent_its_first_and_sso_accounts_nothing,
    a_sign_in_link_is_mailed_kept_as_its_hash_and_signs_in_once,
    a_new_address_ends_the_links_sent_to_the_old_one,
    a_new_password_ends_a_change_of_address_that_waits,
    a_sign_in_link_is_spent_only_once_its_second_step_passes,
    while_sign_in_links_are_turned_off_none_is_sent_or_signs_anyone_in,
    reset_password_enforces_password_rule_and_clears_pending_magic_link,
    a_reset_link_that_cannot_end_the_sessions_changes_nothing,
    reset_password_emails_owner_and_verify_paths_seed_notification_defaults,
);
