//! Sign-up on OneUptime's cloud, as Node's `EmailProvedSignUp` does it
//! (#13897): every address gets the same answer, and then the email its
//! case calls for.

use crate::common::{
    custom_smtp, sends_email, user, App, NoFetcher, TestResult, HOST, PROJECT, SECRET, TEAM,
};
use crate::provider_pages::set_cookies;
use crate::verification_link::{kept, open};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_auth::account_mail::{AccountMail, AccountMailKind, InMemoryAccountMailer};
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::pg_store::IDENTITY_STORE_UNAVAILABLE_MESSAGE;
use ou_auth::router::{
    build_identity_router, EmailVerificationTokenRecord, GlobalAuthSettings, IdentityAppState,
    IdentityStore, InvitationRecord,
};
use ou_auth::server_sending::{
    SeatLimitChecker, ServerEmailConfig, REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE,
};
use ou_auth::verification_resend::verify_sign_up_resend_token;
use ou_auth::{
    exposes_verification_code_for_e2e, AuthConfig, AuthError, HttpProtocol,
    EXPOSE_VERIFICATION_CODE_SETTING,
};
use ou_config::EnvSource;
use ou_security::disposable_email::DISPOSABLE_EMAIL_SIGN_UP_MESSAGE;
use ou_security::email_domain_blocklist::BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

const SERVER: &str = "https://oneuptime.example.com";
const TOKEN: &str = "6f1e2d3c-4b5a-4c9d-8e7f-0a1b2c3d4e5f";

/// The password the sign-ups here choose, made at run time.
fn password() -> String {
    ["Sign", "Up", "Password", "7"].join("-")
}

/// Email settings with which no email has gone out so far.
fn never_worked() -> ServerEmailConfig {
    ServerEmailConfig {
        server_sending_health: Some(json!({
            "email": { "failingSince": "2026-12-14T10:00:00Z" }
        })),
        ..custom_smtp()
    }
}

/// The accounts app's registration form for `email`, as Node writes it.
fn sign_up(email: &str) -> Value {
    json!({
        "data": {
            "name": "Ada Lovelace",
            "email": email,
            "password": { "_type": "HashedString", "value": password() },
        },
        "miscDataProps": {},
    })
}

/// The status, content type and bytes `app` answers `body` with at `/signup`.
async fn answer_bytes(
    app: &App,
    body: &Value,
) -> Result<(StatusCode, Option<String>, Vec<u8>), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/signup")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(body)?))?;
    let (status, headers, bytes) = app.send(request).await?;
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    Ok((status, content_type, bytes))
}

/// The token of `mail`'s link, which must be `prefix` and then the token.
fn token_after(mail: &AccountMail, prefix: &str) -> Result<String, Box<dyn std::error::Error>> {
    let link = mail.link.as_deref().ok_or("no link")?;
    let token = link.strip_prefix(prefix).ok_or("not the page's link")?;
    assert!(uuid::Uuid::parse_str(token).is_ok(), "{link}");
    Ok(token.to_string())
}

/// Whether `at` is `lifetime` from now, give or take a minute.
fn is_in(at: DateTime<Utc>, lifetime: Duration) -> bool {
    ((at - (Utc::now() + lifetime)).num_seconds()).abs() < 60
}

fn message(text: &str) -> Value {
    json!({ "message": text })
}

/// `answer` without what lets the "check your email" page ask for the email
/// again, once that is checked: a sign-up's resend token for `email`, and
/// the 60 seconds until it may ask.
fn without_resend_token(
    app: &App,
    email: &str,
    mut answer: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let misc = answer["_miscData"].as_object_mut().ok_or("no _miscData")?;
    let token = misc
        .remove("verificationEmailResendToken")
        .ok_or("no resend token")?;
    let key = &app.state.config.token_signing_key;
    let token = token.as_str().ok_or("a resend token that is not text")?;
    let claims = verify_sign_up_resend_token(key, token, Utc::now()).ok_or("not a sign-up's")?;
    assert_eq!(claims.email, email.to_lowercase());
    let available = misc.remove("verificationEmailResendAvailableInSeconds");
    assert_eq!(available, Some(json!(60)));
    Ok(answer)
}

async fn a_new_and_a_taken_address_get_the_same_answer() -> TestResult {
    let app = App::cloud()?;
    app.store
        .upsert_user(user("taken@example.com", &password())?)
        .await?;

    let mut answers = Vec::new();
    for email in ["new@example.com", "taken@example.com"] {
        let (status, content_type, bytes) = answer_bytes(&app, &sign_up(email)).await?;
        let answer = without_resend_token(&app, email, serde_json::from_slice(&bytes)?)?;
        answers.push((status, content_type, answer));
    }
    // Each carries a token for the address it typed, and nothing else apart.
    assert_eq!(answers[0], answers[1]);
    let (status, _, answer) = &answers[0];
    assert_eq!(*status, StatusCode::OK);
    assert_eq!(
        *answer,
        json!({ "_miscData": { "emailVerificationRequired": true } })
    );
    Ok(())
}

async fn a_new_address_gets_an_unverified_account_and_its_welcome() -> TestResult {
    let app = App::cloud()?;
    let (status, _, _) = app
        .post("/api/identity/signup", sign_up("Ada@Example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::SignUpWelcome);
    assert_eq!(sent[0].to, "ada@example.com");
    assert_eq!(
        sent[0].subject,
        "Welcome to OneUptime. Please verify your email."
    );
    let token = token_after(&sent[0], &format!("{SERVER}/accounts/verify-email/"))?;
    let account = app.account("ada@example.com").await?;
    assert!(!account.is_email_verified);
    assert_eq!(account.name, "Ada Lovelace");
    let link = app
        .store
        .find_email_verification_token(&token)
        .await?
        .ok_or("no link kept")?;
    assert_eq!(
        (link.user_id.as_str(), link.email.as_str()),
        (account.id.as_str(), "ada@example.com")
    );
    assert!(is_in(link.expires_at, Duration::days(1)));

    // Signing in waits for the address (and mails a fresh link).
    let login = json!({ "data": { "email": "ada@example.com", "password": password() } });
    let (status, _, _) = app.post("/api/identity/login", login.clone()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The accounts app's verification page, in another browser than the one that signed up.
    let given = json!({ "password": password() });
    let (status, _, answer) = open(&app, &token, given, &[]).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::OK,
            json!({ "_miscData": { "email": "ada@example.com" } })
        )
    );
    assert!(app.account("ada@example.com").await?.is_email_verified);
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[2].kind, AccountMailKind::EmailVerified);
    assert_eq!(
        (sent[2].to.as_str(), sent[2].subject.as_str()),
        ("ada@example.com", "Email Verified.")
    );
    let (status, _, answer) = app.post("/api/identity/login", login).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

async fn a_taken_address_is_told_someone_tried_to_sign_up_with_it() -> TestResult {
    let app = App::cloud()?;
    let mut before = user("ada@example.com", "Existing-Password-1")?;
    before.timezone = Some("Asia/Kolkata".to_string());
    before.clock_format = Some("24-hour".to_string());
    app.store.upsert_user(before.clone()).await?;

    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/signup")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "203.0.113.24")
        .header(
            header::USER_AGENT,
            "Mozilla/5.0 (X11; Linux x86_64; rv:130.0) Gecko/20100101 Firefox/130.0",
        )
        .body(Body::from(sign_up("ada@example.com").to_string()))?;
    let asked = Utc::now();
    let (status, _, _) = app.send(request).await?;
    assert_eq!(status, StatusCode::OK);
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::AccountAlreadyExists);
    assert_eq!(sent[0].to, "ada@example.com");
    assert_eq!(sent[0].subject, "You already have a OneUptime account");
    assert_eq!(
        sent[0].link.as_deref(),
        Some("https://oneuptime.example.com/accounts/login")
    );
    // When, on her own clock, from which address and on which device: how she tells a stranger's
    // sign-up from her own.
    let origins = app.mailer.origins();
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0].request_ip_address, "203.0.113.24");
    assert_eq!(origins[0].request_device, "Firefox 130 on Linux");
    let minutes = [asked, Utc::now()].map(|at| {
        let there = at + Duration::minutes(5 * 60 + 30);
        there.format("%b %-d, %Y, %H:%M IST").to_string()
    });
    assert!(minutes.contains(&origins[0].requested_at), "{origins:?}");
    // Nothing about the account changed.
    let after = app.account("ada@example.com").await?;
    assert_eq!(serde_json::to_value(after)?, serde_json::to_value(before)?);
    Ok(())
}

async fn an_unclaimed_account_gets_its_link_to_finish_setting_up() -> TestResult {
    let app = App::cloud()?;
    let mut invited = user("ada+ops@example.com", "unused")?;
    invited.password_hash = String::new();
    invited.password_salt = None;
    app.store.upsert_user(invited.clone()).await?;

    let (status, _, _) = app
        .post("/api/identity/signup", sign_up("ada+ops@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::CompleteRegistration);
    assert_eq!(sent[0].to, "ada+ops@example.com");
    assert_eq!(sent[0].subject, "Finish setting up your OneUptime account");
    let prefix = format!("{SERVER}/accounts/register?email=ada%2Bops%40example.com&token=");
    let token = token_after(&sent[0], &prefix)?;
    let link = app
        .store
        .find_email_verification_token(&token)
        .await?
        .ok_or("no link kept")?;
    assert_eq!(link.user_id, invited.id);
    assert!(is_in(link.expires_at, Duration::days(7)));
    let after = app.account("ada+ops@example.com").await?;
    assert_eq!(
        serde_json::to_value(after)?,
        serde_json::to_value(&invited)?
    );
    Ok(())
}

async fn a_self_hosted_server_still_signs_a_new_account_in_at_once() -> TestResult {
    let app = App::new()?;
    let (status, headers, answer) = app
        .post("/api/identity/signup", sign_up("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK);
    // Node answers the new account, signed in by its cookies: no tokens.
    let email = json!({ "_type": "Email", "value": "ada@example.com" });
    assert_eq!(answer["email"], email, "{answer}");
    assert!(answer.get("_miscData").is_none(), "{answer}");
    let cookies = headers.get_all(header::SET_COOKIE);
    let names: Vec<&str> = cookies.iter().filter_map(|c| c.to_str().ok()).collect();
    assert!(
        names.iter().any(|c| c.starts_with("user-token=")),
        "{names:?}"
    );
    let ada = app.account("ada@example.com").await?;
    assert!(ada.is_email_verified);
    assert!(app.outbox().await?.is_empty());
    // Signed in, with her permissions built first (`refreshUserAllPermissions`).
    assert_eq!(app.refreshed.users(), [ada.id]);
    Ok(())
}

/// A sign-up form with `extra` filled in too.
fn sign_up_with(email: &str, extra: Value) -> Value {
    let mut body = sign_up(email);
    if let (Some(data), Some(extra)) = (body["data"].as_object_mut(), extra.as_object()) {
        data.extend(extra.clone());
    }
    body
}

/// What Node's `assertFitsAnAccount` gave for these forms: each value is
/// held to its account column, counted in UTF-16 units, in the account
/// table's order.
async fn a_value_longer_than_its_column_is_refused_before_the_answer() -> TestResult {
    let app = App::cloud()?;
    let refusal = |title: &str, max: usize| {
        let text =
            format!("{title} can be at most {max} characters long. Shorten it and try again.");
        (StatusCode::BAD_REQUEST, message(&text))
    };
    let emoji = "\u{1F600}";
    let refused = [
        (json!({ "name": "a".repeat(51) }), refusal("name", 50)),
        (json!({ "name": emoji.repeat(26) }), refusal("name", 50)),
        (
            json!({ "name": { "_type": "Name", "value": "a".repeat(51) } }),
            refusal("name", 50),
        ),
        (
            json!({ "companyName": "c".repeat(101) }),
            refusal("companyName", 100),
        ),
        (
            json!({ "companyName": "c".repeat(101), "name": "a".repeat(51) }),
            refusal("name", 50),
        ),
        (
            json!({ "jobRole": "j".repeat(101) }),
            refusal("jobRole", 100),
        ),
        (
            json!({ "companySize": "s".repeat(101) }),
            refusal("companySize", 100),
        ),
        (
            json!({ "referral": "r".repeat(101) }),
            refusal("referral", 100),
        ),
        (
            json!({ "companyPhoneNumber": "1".repeat(31) }),
            refusal("Phone Number", 30),
        ),
        (
            json!({ "gadSource": "g".repeat(501) }),
            refusal("Google Ads Source", 500),
        ),
        (json!({ "utmUrl": "u".repeat(501) }), refusal("utmUrl", 500)),
        (
            json!({ "utmSource": "u".repeat(501) }),
            refusal("utmSource", 500),
        ),
    ];
    // Each at its own address: an address may only sign up so often.
    for (n, (extra, refusal)) in refused.into_iter().enumerate() {
        let body = sign_up_with(&format!("grace{n}@example.com"), extra.clone());
        let (status, _, answer) = app.post("/api/identity/signup", body).await?;
        assert_eq!((status, answer), refusal, "{extra}");
    }
    assert!(app.outbox().await?.is_empty());
    let fits = [
        json!({ "name": "a".repeat(50) }),
        json!({ "name": emoji.repeat(25) }),
        json!({ "somethingElse": "x".repeat(501) }),
        json!({ "companyName": 12345 }),
        json!({ "companyName": null }),
        json!({ "companyName": 1e101 }),
        json!({ "companyPhoneNumber": "1".repeat(30) }),
    ];
    let checking = json!({ "_miscData": { "emailVerificationRequired": true } });
    for (n, extra) in fits.into_iter().enumerate() {
        let email = format!("ada{n}@example.com");
        let body = sign_up_with(&email, extra.clone());
        let (status, _, answer) = app.post("/api/identity/signup", body).await?;
        let answer = without_resend_token(&app, &email, answer)?;
        assert_eq!(
            (status, answer),
            (StatusCode::OK, checking.clone()),
            "{extra}"
        );
    }
    Ok(())
}

/// A server that makes the account at once refuses it in the create's
/// words, and makes nothing.
async fn a_value_longer_than_its_column_makes_no_account() -> TestResult {
    let app = App::new()?;
    let body = sign_up_with("ada@example.com", json!({ "name": "a".repeat(51) }));
    let (status, _, answer) = app.post("/api/identity/signup", body).await?;
    let refused = message("name length cannot be more than 50 characters");
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused));
    assert!(app
        .store
        .find_user_by_email("ada@example.com")
        .await?
        .is_none());
    Ok(())
}

async fn a_verification_link_works_while_it_is_live_and_for_its_account() -> TestResult {
    let app = App::cloud()?;
    let mut account = user("ada@example.com", &password())?;
    account.is_email_verified = false;
    app.store.upsert_user(account.clone()).await?;
    let link =
        |user_id: &str, email: &str, expires_at: DateTime<Utc>| EmailVerificationTokenRecord {
            token: TOKEN.to_string(),
            user_id: user_id.to_string(),
            email: email.to_string(),
            expires_at,
            created_at: Utc::now(),
        };
    let verify = json!({ "data": { "token": TOKEN } });
    let refused = |text: &str| (StatusCode::BAD_REQUEST, message(text));

    let (status, _, answer) = app
        .post("/api/identity/verify-email", json!({ "data": {} }))
        .await?;
    let incomplete = "This verification link is incomplete. Open the link from the email again, or sign in to get a new one.";
    assert_eq!((status, answer), refused(incomplete));

    let invalid =
        "Invalid link. Please sign in and we will send you a new link to verify your email.";
    let (status, _, answer) = app
        .post("/api/identity/verify-email", verify.clone())
        .await?;
    assert_eq!((status, answer), refused(invalid));

    let expired = link(
        &account.id,
        "ada@example.com",
        Utc::now() - Duration::minutes(1),
    );
    app.store.save_email_verification_token(expired).await?;
    let (status, _, answer) = app
        .post("/api/identity/verify-email", verify.clone())
        .await?;
    let expired =
        "Link expired. Please sign in and we will send you a new link to verify your email.";
    assert_eq!((status, answer), refused(expired));

    let live = Utc::now() + Duration::hours(1);
    let nobody = link(&account.id, "nobody@example.com", live);
    app.store.save_email_verification_token(nobody).await?;
    let (status, _, answer) = app
        .post("/api/identity/verify-email", verify.clone())
        .await?;
    assert_eq!((status, answer), refused(invalid));

    // Another account's link to change its address to Ada's.
    let mut grace = user("grace@example.com", &password())?;
    grace.id = "8e9f0a1b-2c3d-4e5f-9a6b-7c8d9e0f1a2b".to_string();
    let grace = app.store.upsert_user(grace).await?;
    let someone_else = link(&grace.id, "ada@example.com", live);
    app.store
        .save_email_verification_token(someone_else)
        .await?;
    let (status, _, answer) = app
        .post("/api/identity/verify-email", verify.clone())
        .await?;
    let taken = "This email address now belongs to another account, so your email address was not changed. Change it again to a different address.";
    assert_eq!((status, answer), refused(taken));
    assert!(!app.account("ada@example.com").await?.is_email_verified);

    let theirs = link(&account.id.to_ascii_uppercase(), "ada@example.com", live);
    app.store.save_email_verification_token(theirs).await?;
    let given = json!({ "password": password() });
    let (status, _, _) = open(&app, TOKEN, given, &[]).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(app.account("ada@example.com").await?.is_email_verified);
    Ok(())
}

async fn signing_in_before_verifying_mails_a_fresh_link() -> TestResult {
    let app = App::cloud()?;
    let mut account = user("ada@example.com", &password())?;
    account.is_email_verified = false;
    app.store.upsert_user(account.clone()).await?;

    let login = json!({ "data": { "email": "ada@example.com", "password": password() } });
    let (status, _, answer) = app.post("/api/identity/login", login).await?;
    let unverified = "Email is not verified. We have sent you an email with the verification link. Please do not forget to check spam.";
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, message(unverified))
    );
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::VerifyEmail);
    assert_eq!(
        (sent[0].to.as_str(), sent[0].subject.as_str()),
        ("ada@example.com", "Please verify email.")
    );
    let token = token_after(&sent[0], &format!("{SERVER}/accounts/verify-email/"))?;
    let link = app
        .store
        .find_email_verification_token(&token)
        .await?
        .ok_or("no link kept")?;
    assert_eq!(link.user_id, account.id);
    assert!(is_in(link.expires_at, Duration::days(1)));

    // A wrong password learns nothing, and sends nothing.
    let wrong = json!({ "data": { "email": "ada@example.com", "password": "Wrong-Password-1" } });
    let (status, _, answer) = app.post("/api/identity/login", wrong).await?;
    let mismatch = "Email or password does not match.";
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, message(mismatch))
    );
    assert_eq!(app.outbox().await?.len(), 1);
    Ok(())
}

async fn a_link_is_resent_for_no_address_alone() -> TestResult {
    let app = App::cloud()?;
    let mut account = user("ada@example.com", &password())?;
    account.is_email_verified = false;
    app.store.upsert_user(account).await?;
    let invalid = "This verification request is no longer valid. Sign in with your email and password and we will send you a new verification link.";
    // Node's route throws it, so it is in `error`.
    let refused = (StatusCode::BAD_REQUEST, json!({ "error": invalid }));
    for body in [
        json!({ "data": { "email": "ada@example.com" } }),
        json!({ "data": { "verificationToken": TOKEN } }),
        json!({}),
    ] {
        let (status, _, answer) = app
            .post("/api/identity/resend-verification-email", body)
            .await?;
        assert_eq!((status, answer), refused);
    }
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

async fn a_sign_up_whose_account_cannot_be_saved_is_answered_alike_and_sends_nothing() -> TestResult
{
    let app = App::cloud()?;
    app.store.simulate_account_store_outage(true);
    let (status, _, answer) = app
        .post("/api/identity/signup", sign_up("ada@example.com"))
        .await?;
    let answer = without_resend_token(&app, "ada@example.com", answer)?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::OK,
            json!({ "_miscData": { "emailVerificationRequired": true } })
        )
    );
    assert!(app.outbox().await?.is_empty());
    app.store.simulate_account_store_outage(false);
    assert!(app
        .store
        .find_user_by_email("ada@example.com")
        .await?
        .is_none());
    Ok(())
}

/// OneUptime's cloud as the end-to-end stack runs it, with Node's test-only
/// seam on (`EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E=true`).
fn cloud_for_e2e() -> Result<App, Box<dyn std::error::Error>> {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    config.exposes_verification_code_for_e2e = true;
    App::with_config(config)
}

/// The end-to-end stack's sign-up (`submitSignup`): the answer hands it the
/// welcome's token, kept already, which it follows as the email's link
/// would, in the same browser, and then it signs in.
async fn with_the_test_seam_on_a_new_address_is_handed_its_kept_welcome_token() -> TestResult {
    let app = cloud_for_e2e()?;
    let (status, headers, answer) = app
        .post("/api/identity/signup", sign_up("Ada@Example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let token = answer["_miscData"]["emailVerificationToken"]
        .as_str()
        .ok_or("no token handed out")?
        .to_string();
    assert_eq!(
        without_resend_token(&app, "Ada@Example.com", answer)?,
        json!({ "_miscData": {
            "emailVerificationRequired": true,
            "emailVerificationToken": token,
        } })
    );
    // Kept before the answer: nothing has waited for work after it.
    let link = app
        .store
        .find_email_verification_token(&token)
        .await?
        .ok_or("the token was not kept before the answer")?;
    assert_eq!(link.email, "ada@example.com");
    assert!(is_in(link.expires_at, Duration::days(1)));
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, AccountMailKind::SignUpWelcome);
    let mailed = token_after(&sent[0], &format!("{SERVER}/accounts/verify-email/"))?;
    assert_eq!(mailed, token);

    let (status, _, answer) = open(&app, &token, json!({}), &kept(&headers)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let login = json!({ "data": { "email": "ada@example.com", "password": password() } });
    let (status, _, answer) = app.post("/api/identity/login", login).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    Ok(())
}

/// An address that has an account is acted on before the answer too, and
/// is handed nothing: its answer is every address's.
async fn with_the_test_seam_on_an_address_with_an_account_is_handed_nothing() -> TestResult {
    let app = cloud_for_e2e()?;
    app.store
        .upsert_user(user("taken@example.com", "Existing-Password-1")?)
        .await?;
    let mut invited = user("invited@example.com", "unused")?;
    invited.password_hash = String::new();
    invited.password_salt = None;
    app.store.upsert_user(invited).await?;

    for (email, kind) in [
        ("taken@example.com", AccountMailKind::AccountAlreadyExists),
        ("invited@example.com", AccountMailKind::CompleteRegistration),
    ] {
        let (status, _, answer) = app.post("/api/identity/signup", sign_up(email)).await?;
        let answer = without_resend_token(&app, email, answer)?;
        assert_eq!(
            (status, answer),
            (
                StatusCode::OK,
                json!({ "_miscData": { "emailVerificationRequired": true } })
            )
        );
        // Mailed before the answer, without waiting for work after it.
        let sent = app.mailer.sent();
        assert_eq!(sent.last().map(|mail| &mail.kind), Some(&kind), "{sent:?}");
    }
    Ok(())
}

/// Off, as in every shipped configuration: the answer carries no token, and
/// the address is acted on only after it.
async fn with_the_test_seam_off_no_token_leaves_in_the_answer() -> TestResult {
    let app = App::cloud()?;
    let (status, _, bytes) = answer_bytes(&app, &sign_up("ada@example.com")).await?;
    assert_eq!(status, StatusCode::OK);
    let answer = without_resend_token(&app, "ada@example.com", serde_json::from_slice(&bytes)?)?;
    assert_eq!(
        answer,
        json!({ "_miscData": { "emailVerificationRequired": true } })
    );
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    let token = token_after(&sent[0], &format!("{SERVER}/accounts/verify-email/"))?;
    assert!(!String::from_utf8_lossy(&bytes).contains(&token));
    Ok(())
}

/// A server that does not prove addresses signs the account in at once, and
/// hands out no token, even with the seam on.
async fn a_self_hosted_server_hands_out_no_token_even_with_the_seam_on() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.exposes_verification_code_for_e2e = true;
    let app = App::with_config(config)?;
    let (status, _, bytes) = answer_bytes(&app, &sign_up("ada@example.com")).await?;
    assert_eq!(status, StatusCode::OK);
    let answer: Value = serde_json::from_slice(&bytes)?;
    assert!(answer.get("_miscData").is_none(), "{answer}");
    assert!(!String::from_utf8_lossy(&bytes).contains("emailVerificationToken"));
    assert!(!String::from_utf8_lossy(&bytes).contains("verificationEmailResendToken"));
    Ok(())
}

/// The seam is on only for `true` written exactly so, as Node's
/// `parseBooleanEnvVar(..., false, { isExact: true })` reads it; any other
/// value keeps it off and says so in Node's words.
#[test]
fn the_test_seam_is_on_only_for_true_written_exactly() {
    let read = |value: Option<&str>| {
        let env = match value {
            Some(value) => EnvSource::from_pairs([(EXPOSE_VERIFICATION_CODE_SETTING, value)]),
            None => EnvSource::new(),
        };
        let mut warnings = Vec::new();
        let is_on = exposes_verification_code_for_e2e(&env, &mut warnings);
        let said: Vec<String> = warnings
            .into_iter()
            .map(|warning| warning.message)
            .collect();
        (is_on, said)
    };
    assert_eq!(read(Some("true")), (true, vec![]));
    for quiet in [None, Some(""), Some("  "), Some("false")] {
        assert_eq!(read(quiet), (false, vec![]), "{quiet:?}");
    }
    for refused in ["TRUE", "True", " true", "1", "yes", "on"] {
        let said = format!(
            "Invalid environment variable EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E=\"{refused}\" (expected true or false, exactly as written). Falling back to default false. Set EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E=true or EXPOSE_VERIFICATION_CODE_IN_API_RESPONSE_FOR_E2E=false."
        );
        assert_eq!(read(Some(refused)), (false, vec![said]), "{refused:?}");
    }
}

/// Node's rule for a new password (`getPasswordValidationError`), asked of
/// a sign-up's form once sign-up is known to be open: a password it refuses
/// makes no account and sends no email, on the hosted service and a
/// self-hosted server alike. Node throws the refusal, so it is in `error`. Each word is
/// what Node's rule gives the field, as Node's sign-up hands it over.
async fn a_password_the_rule_refuses_makes_no_account() -> TestResult {
    let short = "Password must be at least 15 characters.";
    let predictable = "Choose a less predictable password. Try a few unrelated words.";
    let hashed = |value: Value| json!({ "_type": "HashedString", "value": value });
    let refused = [
        (json!("sample"), short),
        (json!("PasswordPassword"), predictable),
        (json!("123456789012345"), predictable),
        (hashed(json!("sample")), short),
        (
            hashed(json!(123_456_789_012_345_u64)),
            "Password must be a string.",
        ),
        (Value::Null, "Password is required."),
        (json!(" \u{a0}\u{feff} "), "Password cannot be blank."),
    ];
    for app in [App::cloud()?, App::new()?] {
        for (password, refusal) in &refused {
            let mut body = sign_up("ada@example.com");
            body["data"]["password"] = password.clone();
            let (status, _, answer) = app.post("/api/identity/signup", body).await?;
            let expected = (StatusCode::BAD_REQUEST, json!({ "error": refusal }));
            assert_eq!((status, answer), expected, "{password}");
        }
        let account = app.store.find_user_by_email("ada@example.com").await?;
        assert!(account.is_none());
        assert!(app.mailer.sent().is_empty());
    }

    // Sign-up turned off is said first, in `message`, as Node sends it.
    let app = App::cloud()?;
    app.store.set_global_settings(GlobalAuthSettings {
        disable_signup: true,
        ..GlobalAuthSettings::default()
    });
    let mut weak = sign_up("ada@example.com");
    weak["data"]["password"] = json!("sample");
    let (status, _, answer) = app.post("/api/identity/signup", weak).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let turned_off = answer["message"].as_str().unwrap_or_default();
    assert!(turned_off.starts_with("Sign up is turned off"), "{answer}");
    Ok(())
}

/// While sign-up is turned off, everybody who fills in its form gets the same answer. Somebody
/// who is invited to a team is emailed the link to their account (`refuseWhileSignUpIsOff`), and
/// so is somebody who is in one before they ever signed up: a master admin accepted for them, or
/// the server adds people without an invitation (#14611). Nobody else is sent anything.
async fn while_sign_up_is_off_only_somebody_of_a_team_is_sent_a_link() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    app.store.set_global_settings(GlobalAuthSettings {
        disable_signup: true,
        ..GlobalAuthSettings::default()
    });
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let (invited, added) = (Some(false), Some(true));
    for (address, has_password, has_accepted) in [
        ("member@example.com", true, added),
        ("no-longer-invited@example.com", false, None),
        ("invited@example.com", false, invited),
        ("added@example.com", false, added),
    ] {
        let mut account = user(address, &password())?;
        if !has_password {
            account.password_hash = String::new();
            account.password_salt = None;
        }
        app.store.upsert_user(account).await?;
        if let Some(accepted) = has_accepted {
            app.store.seed_invitation(InvitationRecord {
                token: Uuid::new_v4().to_string(),
                email: address.to_string(),
                project_id: PROJECT.to_string(),
                team_id: TEAM.to_string(),
                accepted,
            });
        }
    }
    for address in [
        "nobody@example.com",
        "member@example.com",
        "no-longer-invited@example.com",
        "invited@example.com",
        "added@example.com",
    ] {
        let (status, _, answer) = app.post("/api/identity/signup", sign_up(address)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let turned_off = answer["message"].as_str().unwrap_or_default();
        assert!(turned_off.starts_with("Sign up is turned off"), "{answer}");
    }
    let mail = app.outbox().await?;
    let mut sent: Vec<_> = mail
        .iter()
        .map(|mail| (mail.to.as_str(), mail.kind))
        .collect();
    // Each goes out on its own, in whichever order they are done.
    sent.sort_unstable_by_key(|&(to, _)| to);
    let link = AccountMailKind::CompleteRegistration;
    let expected = [("added@example.com", link), ("invited@example.com", link)];
    assert_eq!(sent, expected);
    Ok(())
}

/// While the server requires single sign-on, no account is made with a
/// password (`SsoRequiredSignIn.assertSignUpAllowed`): the sign-up is
/// refused before anything else of its form is asked, its password
/// included. Node throws the refusal, so it is in `error`.
async fn while_sso_is_required_no_account_is_made_with_a_password() -> TestResult {
    let sso = "This server requires single sign-on (SSO), so accounts are not created with a password. Sign in with SSO instead.";
    let refused = (StatusCode::BAD_REQUEST, json!({ "error": sso }));
    for app in [App::cloud()?, App::new()?] {
        app.store.set_global_settings(GlobalAuthSettings {
            is_sso_required: true,
            ..GlobalAuthSettings::default()
        });
        let ada = sign_up("ada@example.com");
        let (status, _, answer) = app.post("/api/identity/signup", ada).await?;
        assert_eq!((status, answer), refused);
        let mut weak = sign_up("ada@example.com");
        weak["data"]["password"] = json!("sample");
        let (status, _, answer) = app.post("/api/identity/signup", weak).await?;
        assert_eq!((status, answer), refused);
        let account = app.store.find_user_by_email("ada@example.com").await?;
        assert!(account.is_none());
        assert!(app.mailer.sent().is_empty());
    }
    Ok(())
}

/// On a self-hosted server whose email can send publicly (`ServerSendingStatus`),
/// the very first account still signs up immediately (becoming master admin),
/// while every subsequent sign-up uses email-proved verification — and falls
/// back to immediate sign-in if email is recorded as failing and never worked (#13938).
async fn self_hosted_with_configured_email_proves_address_by_email_except_first_admin() -> TestResult
{
    let app = App::new()?;
    sends_email(&app);

    // 1. Very first account signs up immediately as master admin, verified, and gets
    //    the "Your account is ready" welcome email when email can send publicly (#14490).
    let (status, _, first) = app
        .post("/api/identity/signup", sign_up("admin@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["isMasterAdmin"], true);
    assert_eq!(first["isEmailVerified"], true);
    let ready_mail = app.outbox().await?;
    assert_eq!(ready_mail.len(), 1);
    let ready = AccountMailKind::AccountReady {
        is_master_admin: true,
    };
    assert_eq!(
        (ready_mail[0].kind, ready_mail[0].subject.as_str()),
        (ready, "Welcome to OneUptime. Your account is ready.")
    );

    // 2. Subsequent sign-up proves address by email, creating an unverified user.
    let (status, _, second) = app
        .post("/api/identity/signup", sign_up("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["_miscData"]["emailVerificationRequired"], true);
    assert!(second["_miscData"]["verificationEmailResendToken"]
        .as_str()
        .is_some_and(|t| !t.is_empty()));
    let mail = app.outbox().await?;
    assert_eq!(mail.len(), 2);
    assert_eq!(mail[1].kind, AccountMailKind::SignUpWelcome);
    let ada = app.account("ada@example.com").await?;
    assert!(!ada.is_email_verified);

    // 3. Taken address gets the exact same email-verification-required answer (no enumeration).
    let (status, _, dup) = app
        .post("/api/identity/signup", sign_up("admin@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{dup}");
    assert_eq!(dup["_miscData"]["emailVerificationRequired"], true);
    let mail = app.outbox().await?;
    assert_eq!(mail.len(), 3);
    assert_eq!(mail[2].kind, AccountMailKind::AccountAlreadyExists);

    // 4. When email is failing and never worked, self-hosted falls back to immediate sign-in.
    app.store.set_server_email_config(Some(never_worked()));
    let (status, _, third) = app
        .post("/api/identity/signup", sign_up("grace@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{third}");
    assert_eq!(third["isEmailVerified"], true);
    assert!(third.get("_miscData").is_none());
    Ok(())
}

/// A self-hosted server whose environment says how it sends email (`GLOBAL_EMAIL_*`), as Docker
/// Compose and the Helm chart set it up, proves an address as one set up in the Admin Dashboard
/// does: nobody signs in to an account at an address they do not hold.
async fn self_hosted_with_email_set_by_environment_proves_address_by_email() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.environment = EnvSource::from_pairs([
        ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@example.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
    ]);
    let app = App::with_config(config)?;

    // The first account is the server's admin: signed in at once, and told it is ready.
    let (status, _, first) = app
        .post("/api/identity/signup", sign_up("admin@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["isMasterAdmin"], true);
    let mail = app.outbox().await?;
    assert_eq!(mail.len(), 1, "{mail:?}");
    let ready = AccountMailKind::AccountReady {
        is_master_admin: true,
    };
    assert_eq!(
        (mail[0].kind, mail[0].subject.as_str()),
        (ready, "Welcome to OneUptime. Your account is ready.")
    );

    // Everybody after it is not signed in until they follow the link sent to the address.
    let (status, headers, second) = app
        .post("/api/identity/signup", sign_up("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["_miscData"]["emailVerificationRequired"], true);
    let set = set_cookies(&headers);
    assert!(!set.iter().any(|c| c.starts_with("user-token=")), "{set:?}");
    let mail = app.outbox().await?;
    assert_eq!(mail.len(), 2, "{mail:?}");
    assert_eq!(mail[1].kind, AccountMailKind::SignUpWelcome);
    assert!(!app.account("ada@example.com").await?.is_email_verified);
    Ok(())
}

/// While a self-hosted server cannot read whether its email is set up, nobody signs up without
/// proving their address: the sign-up is refused and makes nothing, until the server can.
async fn a_sign_up_waits_while_the_servers_email_settings_cannot_be_read() -> TestResult {
    let app = App::new()?;
    let admin = user("admin@example.com", "Old-Password-1")?;
    app.store.upsert_user(admin).await?;
    sends_email(&app);

    app.store.simulate_server_email_config_outage(true);
    let (status, headers, answer) = app
        .post("/api/identity/signup", sign_up("ada@example.com"))
        .await?;
    let refused = (
        StatusCode::SERVICE_UNAVAILABLE,
        message(IDENTITY_STORE_UNAVAILABLE_MESSAGE),
    );
    assert_eq!((status, answer), refused);
    assert!(!headers.contains_key(header::SET_COOKIE), "{headers:?}");
    let account = app.store.find_user_by_email("ada@example.com").await?;
    assert!(account.is_none(), "{account:?}");
    assert!(app.outbox().await?.is_empty());

    app.store.simulate_server_email_config_outage(false);
    let (status, _, answer) = app
        .post("/api/identity/signup", sign_up("ada@example.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["_miscData"]["emailVerificationRequired"], true);
    // The account is made, and its email sent, once the request is answered.
    let mail = app.outbox().await?;
    assert_eq!(mail.len(), 1, "{mail:?}");
    assert_eq!(mail[0].kind, AccountMailKind::SignUpWelcome);
    assert!(!app.account("ada@example.com").await?.is_email_verified);
    Ok(())
}

/// A self-hosted server that does not prove an address by email gives nobody the account of
/// somebody invited. Where it has no email set up it says that their link cannot be sent
/// (`REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE`, #13938); where what is set up never worked yet,
/// it sends the link. The account waits for whoever opens it.
async fn an_invited_account_is_claimed_through_its_emailed_link_alone() -> TestResult {
    const INVITED: &str = "invited@example.com";
    let app = App::new()?;
    let mut invited = user(INVITED, &password())?;
    invited.password_hash = String::new();
    invited.password_salt = None;
    app.store.upsert_user(invited).await?;

    let refused = message(REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE);
    let sent = json!({ "_miscData": { "registrationEmailSent": true } });
    let link = AccountMailKind::CompleteRegistration;
    for (email, expected, mails) in [
        (
            ServerEmailConfig::default(),
            (StatusCode::BAD_REQUEST, refused),
            vec![],
        ),
        (never_worked(), (StatusCode::OK, sent), vec![link]),
    ] {
        app.store.set_server_email_config(Some(email));
        let (status, headers, answer) = app.post("/api/identity/signup", sign_up(INVITED)).await?;
        assert_eq!((status, answer), expected);
        assert!(!headers.contains_key(header::SET_COOKIE), "{headers:?}");
        let kinds: Vec<_> = app.outbox().await?.iter().map(|mail| mail.kind).collect();
        assert_eq!(kinds, mails);
        assert_eq!(app.account(INVITED).await?.password_hash, "");
    }
    Ok(())
}

#[derive(Debug)]
struct FullSeatLimit(&'static str);

#[async_trait]
impl SeatLimitChecker for FullSeatLimit {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        Err(AuthError::BadData(self.0.to_string()))
    }
}

/// Enterprise license seat limit check refuses sign-ups on both the
/// email-proved path (thrown before answer) and the immediate self-hosted path
/// (before create), creating no account and sending no email (#13938).
async fn enterprise_seat_limit_refuses_signup_on_both_email_proved_and_immediate_paths(
) -> TestResult {
    let seat_msg = "Your OneUptime Enterprise license has reached its user seat limit.";
    for is_billing in [true, false] {
        let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
        config.is_billing_enabled = is_billing;
        let store = ou_auth::testing::store(&config);
        let mailer = Arc::new(InMemoryAccountMailer::new());
        let state = IdentityAppState::new(
            config,
            store.clone(),
            Arc::new(InMemoryChallengeStore::new()),
            Arc::new(NoFetcher),
        )?
        .with_mailer(mailer.clone())
        .with_seat_limit_checker(Arc::new(FullSeatLimit(seat_msg)));
        let router = build_identity_router(Arc::new(state));

        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/identity/signup")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&sign_up(
                "seat@example.com",
            ))?))?;
        let resp = router.oneshot(req).await?;
        let status = resp.status();
        let bytes = http_body_util::BodyExt::collect(resp.into_body())
            .await?
            .to_bytes();
        let answer: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let expected = if is_billing {
            json!({ "error": seat_msg })
        } else {
            json!({ "message": seat_msg })
        };
        assert_eq!(answer, expected);
        assert!(store
            .find_user_by_email("seat@example.com")
            .await?
            .is_none());
        assert!(mailer.sent().is_empty());
    }
    Ok(())
}

/// OneUptime Cloud makes no account at a disposable email service
/// (`DisposableEmailDomain`): every address at one, or at a subdomain of
/// one, is refused alike, in `error` as Node throws it, whether it has an
/// account or not, before the account is looked up; and nothing is sent.
async fn on_cloud_a_disposable_address_makes_no_account_and_is_told_why() -> TestResult {
    let app = App::cloud()?;
    app.store
        .upsert_user(user("taken@euploading.com", &password())?)
        .await?;
    let refusal = serde_json::to_vec(&json!({ "error": DISPOSABLE_EMAIL_SIGN_UP_MESSAGE }))?;
    let mut answers = Vec::new();
    for email in [
        "new@euploading.com",
        "taken@euploading.com",
        "someone@mail.guerrillamail.com",
        "Someone@SharkLasers.COM",
    ] {
        let (status, content_type, bytes) = answer_bytes(&app, &sign_up(email)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{email}");
        assert_eq!(bytes, refusal, "{email}");
        answers.push((status, content_type));
    }
    answers.dedup();
    assert_eq!(answers.len(), 1, "{answers:?}");
    for email in [
        "new@euploading.com",
        "someone@mail.guerrillamail.com",
        "someone@sharklasers.com",
    ] {
        assert!(
            app.store.find_user_by_email(email).await?.is_none(),
            "{email}"
        );
    }
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

/// An address whose domain only looks like a disposable service's signs
/// up as before.
async fn on_cloud_an_address_that_only_looks_disposable_signs_up() -> TestResult {
    let app = App::cloud()?;
    for email in [
        "someone@not-sharklasers.com",
        "someone@euploading.com.example.org",
    ] {
        let (status, _, bytes) = answer_bytes(&app, &sign_up(email)).await?;
        assert_eq!(status, StatusCode::OK, "{email}");
        let answer = without_resend_token(&app, email, serde_json::from_slice(&bytes)?)?;
        assert_eq!(
            answer,
            json!({ "_miscData": { "emailVerificationRequired": true } })
        );
    }
    // Each answer's email is sent after it, in no set order.
    let mut sent: Vec<String> = app.outbox().await?.into_iter().map(|m| m.to).collect();
    sent.sort();
    assert_eq!(
        sent,
        [
            "someone@euploading.com.example.org",
            "someone@not-sharklasers.com"
        ]
    );
    Ok(())
}

/// No server makes an account at a domain its master admin blocked
/// (`GlobalConfig.blockedEmailDomains`), or at a subdomain of one: refused
/// alike, in `error`, whether the address has an account or not, and nothing
/// is sent. An address at another domain signs up as before.
async fn an_address_at_a_blocked_domain_makes_no_account_on_any_server() -> TestResult {
    let refusal = serde_json::to_vec(&json!({ "error": BLOCKED_EMAIL_DOMAIN_SIGN_UP_MESSAGE }))?;
    // Both servers of a run over PostgreSQL share its one database: the taken address is made
    // once, and each server signs up an address of its own.
    for (server, app) in [App::cloud()?, App::new()?].into_iter().enumerate() {
        app.store.set_global_settings(GlobalAuthSettings {
            blocked_email_domains: Some("blocked-mail.test\n@other-blocked.test".to_string()),
            ..GlobalAuthSettings::default()
        });
        if app
            .store
            .find_user_by_email("taken@blocked-mail.test")
            .await?
            .is_none()
        {
            app.store
                .upsert_user(user("taken@blocked-mail.test", &password())?)
                .await?;
        }
        for email in [
            "new@blocked-mail.test",
            "taken@blocked-mail.test",
            "Someone@Mail.Blocked-Mail.TEST",
            "someone@other-blocked.test",
        ] {
            let (status, _, bytes) = answer_bytes(&app, &sign_up(email)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{email}");
            assert_eq!(bytes, refusal, "{email}");
        }
        for email in [
            "new@blocked-mail.test",
            "someone@mail.blocked-mail.test",
            "someone@other-blocked.test",
        ] {
            assert!(
                app.store.find_user_by_email(email).await?.is_none(),
                "{email}"
            );
        }
        assert!(app.mailer.sent().is_empty());

        // An address at another domain signs up as before.
        let (status, _, answer) = app
            .post(
                "/api/identity/signup",
                sign_up(&format!("someone{server}@example.com")),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    Ok(())
}

/// A self-hosted server makes its own rules about who signs up.
async fn a_self_hosted_server_signs_up_an_address_at_a_disposable_service() -> TestResult {
    let app = App::new()?;
    let (status, _, answer) = app
        .post("/api/identity/signup", sign_up("someone@euploading.com"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let someone = app.account("someone@euploading.com").await?;
    assert!(someone.is_email_verified);
    Ok(())
}

/// While sign-up is turned off, an invited person posting the Accounts page's
/// typed `{ "_type": "Email", "value": ... }` payload still receives their
/// completion link.
async fn while_sign_up_is_off_an_invited_typed_email_envelope_still_gets_its_link() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    app.store.set_global_settings(GlobalAuthSettings {
        disable_signup: true,
        ..GlobalAuthSettings::default()
    });
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let mut account = user("invited-typed@example.com", &password())?;
    account.password_hash = String::new();
    account.password_salt = None;
    app.store.upsert_user(account).await?;
    app.store.seed_invitation(InvitationRecord {
        token: Uuid::new_v4().to_string(),
        email: "invited-typed@example.com".to_string(),
        project_id: PROJECT.to_string(),
        team_id: TEAM.to_string(),
        accepted: false,
    });

    let typed_body = json!({
        "data": {
            "name": { "_type": "Name", "value": "Ada Lovelace" },
            "email": { "_type": "Email", "value": "  Invited-Typed@Example.com  " },
            "password": { "_type": "HashedString", "value": password() },
        },
        "miscDataProps": {},
    });
    let (status, _, answer) = app.post("/api/identity/signup", typed_body).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let turned_off = answer["message"].as_str().unwrap_or_default();
    assert!(turned_off.starts_with("Sign up is turned off"), "{answer}");

    let mail = app.outbox().await?;
    let sent: Vec<_> = mail
        .iter()
        .map(|mail| (mail.kind, mail.to.as_str()))
        .collect();
    assert_eq!(
        sent,
        [(
            AccountMailKind::CompleteRegistration,
            "invited-typed@example.com"
        )]
    );
    Ok(())
}

ou_auth::twin_tests!(
    an_address_at_a_blocked_domain_makes_no_account_on_any_server,
    on_cloud_a_disposable_address_makes_no_account_and_is_told_why,
    on_cloud_an_address_that_only_looks_disposable_signs_up,
    a_self_hosted_server_signs_up_an_address_at_a_disposable_service,
    while_sso_is_required_no_account_is_made_with_a_password,
    a_password_the_rule_refuses_makes_no_account,
    with_the_test_seam_on_a_new_address_is_handed_its_kept_welcome_token,
    with_the_test_seam_on_an_address_with_an_account_is_handed_nothing,
    with_the_test_seam_off_no_token_leaves_in_the_answer,
    a_self_hosted_server_hands_out_no_token_even_with_the_seam_on,
    a_new_and_a_taken_address_get_the_same_answer,
    a_new_address_gets_an_unverified_account_and_its_welcome,
    a_taken_address_is_told_someone_tried_to_sign_up_with_it,
    an_unclaimed_account_gets_its_link_to_finish_setting_up,
    a_self_hosted_server_still_signs_a_new_account_in_at_once,
    a_value_longer_than_its_column_is_refused_before_the_answer,
    a_value_longer_than_its_column_makes_no_account,
    a_verification_link_works_while_it_is_live_and_for_its_account,
    signing_in_before_verifying_mails_a_fresh_link,
    a_link_is_resent_for_no_address_alone,
    a_sign_up_whose_account_cannot_be_saved_is_answered_alike_and_sends_nothing,
    self_hosted_with_configured_email_proves_address_by_email_except_first_admin,
    self_hosted_with_email_set_by_environment_proves_address_by_email,
    a_sign_up_waits_while_the_servers_email_settings_cannot_be_read,
    an_invited_account_is_claimed_through_its_emailed_link_alone,
    while_sign_up_is_off_only_somebody_of_a_team_is_sent_a_link,
    while_sign_up_is_off_an_invited_typed_email_envelope_still_gets_its_link,
    enterprise_seat_limit_refuses_signup_on_both_email_proved_and_immediate_paths,
);
