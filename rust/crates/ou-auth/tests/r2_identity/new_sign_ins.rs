//! A sign-in that nothing but the password said who it is, from a device or a country the account
//! was not used from: its owner is told once the answer has gone, so that a password somebody
//! else has does not go unseen. Nobody has to do anything more to sign in.

use crate::common::{query_value, user, App, Idp, TestResult, HOST, SECRET};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::{AccountSecurityEvent, AccountSecurityMail, UndeliveredAccountMailer};
use ou_auth::crypto_tokens::{generate_totp_code, generate_totp_secret, totp_otp_url};
use ou_auth::router::{IdentityStore, TotpAuthenticatorRecord, UserRecord};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_config::EnvSource;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const ADA: &str = "ada@example.com";
const LOGIN: &str = "/api/identity/login";
const CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36";
const OLDER_CHROME: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36";
const FIREFOX: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:133.0) Gecko/20100101 Firefox/133.0";

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

fn password() -> String {
    ["Correct", "Horse", "Battery", "1"].join("-")
}

/// A server whose CDN names the country and the city of each request.
fn app_that_knows_places() -> Fallible<App> {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.environment = EnvSource::from_pairs([
        ("TRUSTED_GEO_COUNTRY_HEADER", "CF-IPCountry"),
        ("TRUSTED_GEO_CITY_HEADER", "CF-IPCity"),
    ]);
    App::with_config(config)
}

/// Ada's account, with `change` made to it before it is saved.
async fn ada(app: &App, change: impl FnOnce(&mut UserRecord)) -> Fallible<UserRecord> {
    let mut ada = user(ADA, &password())?;
    change(&mut ada);
    Ok(app.store.upsert_user(ada).await?)
}

/// Asks `path` for a sign-in with `data`, from `browser` in the city of the country.
async fn ask(
    app: &App,
    path: &str,
    data: Value,
    browser: &str,
    (city, country): (&str, &str),
) -> Fallible<(StatusCode, HeaderMap, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::USER_AGENT, browser)
        .header("cf-ipcity", city)
        .header("cf-ipcountry", country)
        .body(Body::from(serde_json::to_vec(&json!({ "data": data }))?))?;
    let (status, headers, body) = app.send(request).await?;
    Ok((status, headers, serde_json::from_slice(&body)?))
}

/// Signs in to `email` with its password alone, which has to let them in.
async fn sign_in(app: &App, email: &str, browser: &str, place: (&str, &str)) -> TestResult {
    let data = json!({ "email": email, "password": password() });
    let (status, headers, answer) = ask(app, LOGIN, data, browser, place).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let has_token = answer["_miscData"]["accessToken"].is_string();
    assert!(
        has_token && headers.contains_key(header::SET_COOKIE),
        "{answer}"
    );
    Ok(())
}

/// The new sign-ins that owners were told of so far, once the work after the answers is done.
async fn told(app: &App) -> Fallible<Vec<AccountSecurityMail>> {
    app.outbox().await?;
    let mut mails = app.mailer.sent_security();
    mails.retain(|mail| mail.event == AccountSecurityEvent::NewSignIn);
    Ok(mails)
}

async fn an_owner_is_told_of_each_new_device_and_country_once() -> TestResult {
    let app = app_that_knows_places()?;
    ada(&app, |ada| {
        ada.language = Some("de".to_string());
        ada.timezone = Some("Asia/Kolkata".to_string());
    })
    .await?;
    let berlin = ("Berlin", "DE");
    let mut expected: Vec<(&str, &str)> = Vec::new();
    for (browser, place, new, case) in [
        (OLDER_CHROME, berlin, None, "the first sign-in"),
        (CHROME, berlin, None, "its next version"),
        (CHROME, ("Kiel", "DE"), None, "another city"),
        (CHROME, ("", "XX"), None, "a place nobody names"),
        (
            FIREFOX,
            berlin,
            Some(("Firefox 133 on Linux", "Berlin, Germany")),
            "another browser",
        ),
        (
            CHROME,
            ("Lyon", "FR"),
            Some(("Chrome 143 on Windows", "Lyon, France")),
            "abroad",
        ),
        (CHROME, ("Nice", "FR"), None, "abroad again"),
        (FIREFOX, ("Nice", "FR"), None, "both known by now"),
        (
            "Acme-Backup/1",
            berlin,
            Some(("Unbekanntes Gerät", "Berlin, Germany")),
            "a program nobody knows",
        ),
        (CHROME, berlin, None, "back home"),
    ] {
        sign_in(&app, ADA, browser, place).await?;
        expected.extend(new);
        let mails = told(&app).await?;
        let said: Vec<(&str, &str)> = mails
            .iter()
            .map(|mail| {
                let origin = &mail.origin;
                (
                    origin.request_device.as_str(),
                    origin.request_location.as_str(),
                )
            })
            .collect();
        assert_eq!(said, expected, "{case}");
        // To the account's address, in her language and on her own clock.
        for mail in &mails {
            assert_eq!(
                (mail.to.as_str(), mail.language.as_deref()),
                (ADA, Some("de")),
                "{case}"
            );
            let at = &mail.origin.requested_at;
            assert!(at.ends_with("IST"), "{at}");
        }
    }
    // It is the only thing she is told, and nothing but an email.
    assert_eq!(app.mailer.sent_security().len(), expected.len());
    Ok(())
}

/// A server whose CDN names no place goes by the device alone.
async fn a_server_that_knows_no_place_goes_by_the_device() -> TestResult {
    let app = App::new()?;
    ada(&app, |_| {}).await?;
    for (browser, place, count) in [
        (CHROME, ("Berlin", "DE"), 0),
        (CHROME, ("Lyon", "FR"), 0),
        (FIREFOX, ("Berlin", "DE"), 1),
    ] {
        sign_in(&app, ADA, browser, place).await?;
        let mails = told(&app).await?;
        assert_eq!(mails.len(), count, "{browser} in {place:?}");
        assert!(mails
            .iter()
            .all(|mail| mail.origin.request_location.is_empty()));
    }
    Ok(())
}

/// What an account was used from is its own, and counts after its sessions have ended: signing
/// out every evening is not a reason for an email every morning.
async fn ended_sessions_count_and_other_peoples_do_not() -> TestResult {
    let app = App::new()?;
    let place = ("Berlin", "DE");
    ada(&app, |_| {}).await?;
    let grace = "grace@example.com";
    app.store.upsert_user(user(grace, &password())?).await?;
    sign_in(&app, grace, FIREFOX, place).await?;
    for _ in 0..3 {
        sign_in(&app, ADA, CHROME, place).await?;
        let account = app.account(ADA).await?;
        for session in app.store.list_user_sessions(&account.id).await? {
            assert!(app.store.revoke_session(&session.id, None, None).await?);
        }
    }
    assert!(told(&app).await?.is_empty());

    // Grace's browser is new to Ada's account.
    sign_in(&app, ADA, FIREFOX, place).await?;
    let mails = told(&app).await?;
    let to: Vec<&str> = mails.iter().map(|mail| mail.to.as_str()).collect();
    assert_eq!(to, [ADA]);
    Ok(())
}

/// The sessions of an account that nobody used for months are deleted. Its owner is told of the
/// next sign-in, and that of an account nobody has ever signed in to is told nobody.
async fn an_account_unused_for_months_is_not_a_new_one() -> TestResult {
    let app = App::new()?;
    let Some(postgres) = app.store.postgres() else {
        // Only the database keeps when an account was last used.
        return Ok(());
    };
    let ada = ada(&app, |_| {}).await?;
    let grace = "grace@example.com";
    app.store.upsert_user(user(grace, &password())?).await?;
    sqlx::query(
        r#"UPDATE "User" SET "lastActive" = now() - interval '5 months' WHERE "_id" = $1::uuid"#,
    )
    .bind(&ada.id)
    .execute(postgres.pool())
    .await?;
    for email in [ADA, grace] {
        sign_in(&app, email, CHROME, ("Berlin", "DE")).await?;
    }
    let mails = told(&app).await?;
    let to: Vec<&str> = mails.iter().map(|mail| mail.to.as_str()).collect();
    assert_eq!(to, [ADA]);
    Ok(())
}

/// Whoever signs in with more than a password is not told: a second step, an emailed link and
/// single sign-on each say more of who it is than a password does.
async fn a_sign_in_with_more_than_a_password_is_not_told() -> TestResult {
    let app = App::new()?;
    let place = ("Berlin", "DE");
    let link = Uuid::new_v4().to_string();
    let account = ada(&app, |ada| {
        ada.magic_link_token = Some(hash_link_token(&link, SECRET));
        ada.magic_link_expires_at = Some(Utc::now() + Duration::minutes(15));
    })
    .await?;
    sign_in(&app, ADA, CHROME, place).await?;

    let by_link = json!({ "magicLinkToken": link });
    let (status, _, answer) = ask(
        &app,
        "/api/identity/login-with-magic-link",
        by_link,
        FIREFOX,
        place,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let (status, _, page) = app.saml_sign_in(&idp, ADA).await?;
    assert_eq!(
        status,
        StatusCode::FOUND,
        "{}",
        String::from_utf8_lossy(&page)
    );

    let secret = generate_totp_secret();
    app.store
        .save_totp_authenticator(TotpAuthenticatorRecord {
            id: Uuid::new_v4().to_string(),
            user_id: account.id.clone(),
            name: "Phone".to_string(),
            otp_url: totp_otp_url(&secret, ADA),
            secret: secret.clone(),
            is_verified: true,
        })
        .await?;
    let read = app.account(ADA).await?;
    let mut two_steps = read.clone();
    two_steps.enable_two_factor_auth = true;
    app.store.update_user(&read, &two_steps).await?;
    let code = generate_totp_code(&secret, u64::try_from(Utc::now().timestamp())?)?;
    let by_password = json!({ "email": ADA, "password": password() });
    let mut both = by_password.clone();
    both["code"] = json!(code);
    let elsewhere = "curl/8.5.0";
    for (path, data, is_signed_in) in [
        (LOGIN, by_password, false),
        ("/api/identity/verify-totp-auth", both, true),
    ] {
        let (status, _, answer) = ask(&app, path, data, elsewhere, place).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["_miscData"]["accessToken"].is_string(), is_signed_in);
    }
    assert!(told(&app).await?.is_empty());
    Ok(())
}

/// A second step set up while signing in is of whoever knew the password: it says no more of who
/// it is than the password did.
async fn a_second_step_set_up_just_now_is_told_as_a_password_alone() -> TestResult {
    let app = App::new()?;
    let place = ("Berlin", "DE");
    ada(&app, |_| {}).await?;
    sign_in(&app, ADA, CHROME, place).await?;
    let read = app.account(ADA).await?;
    let mut required = read.clone();
    required.enable_two_factor_auth = true;
    app.store.update_user(&read, &required).await?;

    let mut data = json!({ "email": ADA, "password": password() });
    let (status, _, answer) = ask(&app, LOGIN, data.clone(), FIREFOX, place).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let misc = &answer["_miscData"];
    assert_eq!(misc["twoFactorEnrolmentRequired"], true, "{answer}");
    assert!(told(&app).await?.is_empty());
    let otp_url = misc["twoFactorOtpUrl"].as_str().ok_or("no app to set up")?;
    let secret = query_value(otp_url, "secret")?;
    data["twoFactorAuthId"] = misc["twoFactorAuthId"].clone();
    data["code"] = json!(generate_totp_code(
        &secret,
        u64::try_from(Utc::now().timestamp())?
    )?);
    let path = "/api/identity/verify-totp-enrolment";
    let (status, _, answer) = ask(&app, path, data, FIREFOX, place).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(told(&app).await?.len(), 1);
    Ok(())
}

/// Two sign-ins at the same moment, from a browser that is new: neither leaves it to the other to
/// tell the owner. Whoever comes later is known.
async fn two_at_the_same_moment_are_never_both_silent() -> TestResult {
    let app = App::new()?;
    let place = ("Berlin", "DE");
    ada(&app, |_| {}).await?;
    sign_in(&app, ADA, CHROME, place).await?;
    let (one, two) = tokio::join!(
        sign_in(&app, ADA, FIREFOX, place),
        sign_in(&app, ADA, FIREFOX, place),
    );
    one?;
    two?;
    let after_both = told(&app).await?.len();
    assert!((1..=2).contains(&after_both), "{after_both}");
    sign_in(&app, ADA, FIREFOX, place).await?;
    assert_eq!(told(&app).await?.len(), after_both);
    Ok(())
}

/// A past that cannot be read keeps nobody out, and nobody is told of what is not known.
async fn a_sign_in_goes_through_when_the_past_cannot_be_read() -> TestResult {
    let place = ("Berlin", "DE");
    let app = App::new()?;
    ada(&app, |_| {}).await?;
    sign_in(&app, ADA, CHROME, place).await?;
    app.store.simulate_sign_in_history_outage(true);
    sign_in(&app, ADA, FIREFOX, place).await?;
    assert!(told(&app).await?.is_empty());
    Ok(())
}

/// A server that sends no email signs people in from anywhere as before.
async fn a_sign_in_goes_through_when_no_email_does() -> TestResult {
    let app = App::new()?.changed(|state| state.with_mailer(Arc::new(UndeliveredAccountMailer)))?;
    ada(&app, |_| {}).await?;
    for browser in [CHROME, FIREFOX] {
        sign_in(&app, ADA, browser, ("Berlin", "DE")).await?;
    }
    app.outbox().await?;
    Ok(())
}

ou_auth::twin_tests!(
    an_owner_is_told_of_each_new_device_and_country_once,
    a_server_that_knows_no_place_goes_by_the_device,
    ended_sessions_count_and_other_peoples_do_not,
    an_account_unused_for_months_is_not_a_new_one,
    a_sign_in_with_more_than_a_password_is_not_told,
    a_second_step_set_up_just_now_is_told_as_a_password_alone,
    two_at_the_same_moment_are_never_both_silent,
    a_sign_in_goes_through_when_the_past_cannot_be_read,
    a_sign_in_goes_through_when_no_email_does,
);
